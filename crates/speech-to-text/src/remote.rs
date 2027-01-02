//! Remote transcription over HTTP, optionally through a loopback SSH bridge.
use crate::languages;
use anyhow::{anyhow, ensure, Context, Result};
use reqwest::{multipart, Client, RequestBuilder, Response, StatusCode, Url};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fmt,
    path::PathBuf,
    process::Stdio,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    io::{self, AsyncReadExt},
    net::{TcpListener, TcpStream},
    sync::OnceCell,
    task::{JoinHandle, JoinSet},
};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteSttConfig {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

impl fmt::Debug for RemoteSttConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteSttConfig")
            .field("api_key", &self.api_key.as_ref().map(|_| "[redacted]"))
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RemoteProbe {
    pub latency_ms: u32,
    pub detail: Option<String>,
}

#[derive(Clone)]
struct SshTarget {
    destination: String,
    port: u16,
    program: PathBuf,
}

impl SshTarget {
    fn parse(authority: &str) -> Result<Self> {
        fn valid(s: &str) -> bool {
            !s.is_empty()
                && !s.starts_with('-')
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        }
        let (destination, port) = authority
            .rsplit_once(':')
            .context("Missing SSH forwarding port")?;
        ensure!(
            port.bytes().all(|b| b.is_ascii_digit()),
            "Invalid SSH forwarding port"
        );
        let port = port.parse::<u16>().context("Invalid SSH forwarding port")?;
        ensure!(port > 0, "Invalid SSH forwarding port");
        let host = if let Some((user, host)) = destination.split_once('@') {
            ensure!(valid(user), "Invalid SSH user");
            host
        } else {
            destination
        };
        let destination =
            if let Some(address) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
                address
                    .parse::<std::net::Ipv6Addr>()
                    .context("Invalid IPv6 address")?;
                format!(
                    "{}{address}",
                    &destination[..destination.len() - host.len()]
                )
            } else {
                ensure!(valid(host), "Invalid SSH host");
                destination.to_owned()
            };
        Ok(Self {
            destination,
            port,
            program: "ssh".into(),
        })
    }
}

struct RemoteEndpoint {
    health: Url,
    transcription: Url,
    ssh: Option<SshTarget>,
}

impl RemoteSttConfig {
    pub fn validate_url(url: &str) -> Result<()> {
        RemoteEndpoint::parse(url).map(|_| ())
    }
}

impl RemoteEndpoint {
    fn parse(input: &str) -> Result<Self> {
        let input = input.trim();
        ensure!(
            !input.contains(['?', '#', '\\'])
                && !input.chars().any(|c| c.is_control() || c.is_whitespace()),
            "Invalid speech URL"
        );
        let (mut url, ssh) = if let Some(rest) = input.strip_prefix("ssh://") {
            let end = rest.find('/').unwrap_or(rest.len());
            let target = SshTarget::parse(&rest[..end])?;
            (
                Url::parse(&format!("http://127.0.0.1{}", &rest[end..]))?,
                Some(target),
            )
        } else {
            let rest = input
                .strip_prefix("http://")
                .or_else(|| input.strip_prefix("https://"))
                .context("Expected HTTP, HTTPS or SSH URL")?;
            ensure!(
                !rest.starts_with('/') && !rest.split('/').next().unwrap_or_default().contains('@'),
                "Invalid speech host"
            );
            (Url::parse(input).context("Invalid speech URL")?, None)
        };
        let base = url.path().trim_end_matches('/');
        let (root, path) = if let Some(prefix) = base.strip_suffix("/audio/transcriptions") {
            (
                prefix.strip_suffix("/v1").unwrap_or(prefix),
                base.to_owned(),
            )
        } else if let Some(root) = base.strip_suffix("/v1") {
            (root, format!("{base}/audio/transcriptions"))
        } else {
            (base, format!("{base}/v1/audio/transcriptions"))
        };
        let mut health = url.clone();
        health.set_path(&format!("{root}/health"));
        url.set_path(&path);
        Ok(Self {
            health,
            transcription: url,
            ssh,
        })
    }
}

type Failure = Arc<Mutex<Option<String>>>;

struct SshForwarder {
    port: u16,
    task: JoinHandle<()>,
    failure: Failure,
}

impl Drop for SshForwarder {
    fn drop(&mut self) {
        // Dropping the accept loop's JoinSet also cancels every child relay.
        self.task.abort();
    }
}

impl SshForwarder {
    async fn start(target: SshTarget) -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let failure = Failure::default();
        let errors = failure.clone();
        let task = tokio::spawn(async move {
            let mut relays = JoinSet::new();
            loop {
                tokio::select! {
                    conn = listener.accept() => {
                        let Ok((mut stream, _)) = conn else { break };
                        let target = target.clone();
                        let errors = errors.clone();
                        relays.spawn(async move {
                            if let Err(error) = relay(&mut stream, target).await {
                                // Publish diagnostics before closing the HTTP connection.
                                *errors.lock().unwrap() = Some(error.to_string());
                            }
                        });
                    }
                    _ = relays.join_next(), if !relays.is_empty() => {}
                }
            }
        });
        Ok(Self {
            port,
            task,
            failure,
        })
    }
}

async fn relay(stream: &mut TcpStream, target: SshTarget) -> Result<()> {
    let mut child = process::tokio_command(target.program)
        .args([
            "-T",
            "-o",
            "BatchMode=yes",
            "-o",
            "ClearAllForwardings=yes",
            "-o",
            "ConnectTimeout=10",
            "-W",
            &format!("127.0.0.1:{}", target.port),
            "--",
            &target.destination,
        ])
        .env_remove("CHRO_STT_API_KEY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let (mut read, mut write) = stream.split();
    let drain = async {
        let mut message = Vec::new();
        let _ = (&mut stderr).take(4096).read_to_end(&mut message).await;
        let _ = io::copy(&mut stderr, &mut io::sink()).await;
        message
    };
    let download = async {
        io::copy(&mut stdout, &mut write).await?;
        child.wait().await
    };
    // SSH can exit first (including on a broken pipe). Otherwise forward
    // the client's write EOF and keep reading the response and diagnostics.
    let response = async { tokio::join!(download, drain) };
    tokio::pin!(response);
    let (status, message) = tokio::select! {
        _ = io::copy(&mut read, &mut stdin) => {
            drop(stdin);
            response.await
        }
        result = &mut response => result,
    };
    let status = status?;
    ensure!(
        status.success(),
        "SSH {status}: {}",
        String::from_utf8_lossy(&message).trim()
    );
    Ok(())
}

pub fn encode_wav_16k_mono(samples: &[f32]) -> Vec<u8> {
    let size = (samples.len() * 2) as u32;
    let mut wav = Vec::with_capacity(44 + size as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + size).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes()); // PCM format chunk length
    wav.extend_from_slice(&1u16.to_le_bytes()); // linear PCM
    wav.extend_from_slice(&1u16.to_le_bytes()); // one channel
    wav.extend_from_slice(&16000u32.to_le_bytes());
    wav.extend_from_slice(&32000u32.to_le_bytes()); // bytes per second
    wav.extend_from_slice(&2u16.to_le_bytes()); // bytes per frame
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&size.to_le_bytes());
    for sample in samples {
        let pcm = (sample.clamp(-1.0, 1.0) * 32768.0).round() as i16;
        wav.extend_from_slice(&pcm.to_le_bytes());
    }
    wav
}

pub(crate) struct RemoteSpeech {
    pub(crate) config: RemoteSttConfig,
    endpoint: RemoteEndpoint,
    client: Client,
    tunnel: OnceCell<SshForwarder>,
}

fn nonempty(value: &Option<String>) -> Option<&str> {
    value.as_deref().map(str::trim).filter(|v| !v.is_empty())
}

impl RemoteSpeech {
    pub(crate) fn new(mut config: RemoteSttConfig) -> Result<Self> {
        config.url = config.url.trim().to_owned();
        let endpoint = RemoteEndpoint::parse(&config.url)?;
        if rustls::crypto::CryptoProvider::get_default().is_none() {
            let _ = rustls::crypto::ring::default_provider().install_default();
        }
        let mut builder = Client::builder()
            .http1_only()
            .pool_idle_timeout(Duration::from_secs(300))
            .timeout(Duration::from_secs(90))
            .redirect(reqwest::redirect::Policy::none());
        if endpoint.ssh.is_some() || endpoint.health.host_str() == Some("127.0.0.1") {
            builder = builder.no_proxy();
        }
        Ok(Self {
            config,
            endpoint,
            client: builder.build()?,
            tunnel: OnceCell::new(),
        })
    }

    pub(crate) fn redact(&self, text: &str) -> String {
        match nonempty(&self.config.api_key) {
            Some(key) => text.replace(key, "[redacted]"),
            None => text.to_owned(),
        }
    }

    async fn url(&self, mut url: Url) -> Result<Url> {
        if let Some(target) = &self.endpoint.ssh {
            let tunnel = self
                .tunnel
                .get_or_try_init(|| SshForwarder::start(target.clone()))
                .await?;
            url.set_port(Some(tunnel.port))
                .map_err(|_| anyhow!("Invalid tunnel port"))?;
        }
        Ok(url)
    }

    async fn send(&self, mut request: RequestBuilder) -> Result<Response> {
        if let Some(token) = nonempty(&self.config.api_key) {
            request = request.bearer_auth(token);
        }
        request.send().await.map_err(|error| {
            let detail = self
                .tunnel
                .get()
                .and_then(|t| t.failure.lock().unwrap().take())
                .unwrap_or_else(|| error.without_url().to_string());
            anyhow!("{}", self.redact(&detail))
        })
    }

    async fn success(&self, response: Response) -> Result<Response> {
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        let body = response.text().await.unwrap_or_default();
        let json = serde_json::from_str::<Value>(&body).unwrap_or_default();
        let message = json
            .pointer("/error/message")
            .and_then(Value::as_str)
            .unwrap_or(&body);
        anyhow::bail!(
            "HTTP {status}: {}",
            self.redact(message).chars().take(512).collect::<String>()
        )
    }

    async fn post(&self, samples: &[f32], language: Option<&str>) -> Result<Response> {
        let file = multipart::Part::bytes(encode_wav_16k_mono(samples))
            .file_name("audio.wav")
            .mime_str("audio/wav")?;
        let mut form = multipart::Form::new()
            .part("file", file)
            .text(
                "model",
                nonempty(&self.config.model)
                    .unwrap_or("whisper-1")
                    .to_owned(),
            )
            .text("response_format", "json");
        if let Some(code) = language.and_then(languages::code) {
            form = form.text("language", code);
        }
        let url = self.url(self.endpoint.transcription.clone()).await?;
        let response = self.send(self.client.post(url).multipart(form)).await?;
        self.success(response).await
    }

    pub(crate) async fn transcribe(
        &self,
        samples: &[f32],
        language: Option<&str>,
    ) -> Result<String> {
        let response = self.post(samples, language).await?;
        let plain = response
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("text/plain"));
        let body = response.text().await.map_err(reqwest::Error::without_url)?;
        let json = serde_json::from_str::<Value>(&body).ok();
        let text = json
            .as_ref()
            .and_then(|v| v["text"].as_str())
            .or_else(|| plain.then_some(body.as_str()))
            .context("Missing transcription text")?;
        Ok(self.redact(text.trim()))
    }

    pub(crate) async fn probe(&self) -> Result<RemoteProbe> {
        let start = Instant::now();
        let url = self.url(self.endpoint.health.clone()).await?;
        let response = self
            .send(self.client.get(url).timeout(Duration::from_secs(8)))
            .await?;
        let detail = match response.status() {
            StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED => {
                drop(response);
                self.post(&[0.0; 4000], None).await?;
                None
            }
            _ => {
                let bytes = self
                    .success(response)
                    .await?
                    .bytes()
                    .await
                    .map_err(reqwest::Error::without_url)?;
                let json = serde_json::from_slice::<Value>(&bytes).unwrap_or_default();
                ensure!(json["ok"] != false, "Speech server is not ready");
                let parts: Vec<_> = ["model", "device"]
                    .iter()
                    .filter_map(|key| json[*key].as_str())
                    .collect();
                (!parts.is_empty())
                    .then(|| self.redact(&parts.join(" / ")).chars().take(160).collect())
            }
        };
        Ok(RemoteProbe {
            latency_ms: start.elapsed().as_millis().try_into().unwrap_or(u32::MAX),
            detail,
        })
    }
}

#[cfg(test)]
mod tests;
