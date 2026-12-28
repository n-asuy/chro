//! One tracing event per write, serialized across the runtime's worker threads.
use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, IsTerminal, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

use crate::runtime_identity::RuntimeIdentity;

const MAX_BYTES: u64 = 10 * 1024 * 1024;
const FILES: usize = 5;
const MASK: &str = "<redacted>";

pub(crate) fn init(identity: &RuntimeIdentity) -> io::Result<()> {
    use tracing_subscriber::fmt::writer::MakeWriterExt;
    let log = ServerLog::open(identity.log_path(), identity.owner_token.clone())?;
    let terminal = io::stdout().is_terminal();
    let copy_warnings = !terminal && crate::parent_watch::owner_pid_from_env().is_some();
    let console = io::stdout.with_filter(move |_| terminal);
    let warnings = io::stderr
        .with_max_level(tracing::Level::WARN)
        .with_filter(move |_| copy_warnings);
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("CHRO_LOG")
                .or_else(|_| tracing_subscriber::EnvFilter::try_from_default_env())
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(Mutex::new(log).and(console).and(warnings))
        .with_ansi(false)
        .with_target(false)
        .init();
    Ok(())
}

struct ServerLog {
    path: PathBuf,
    file: File,
    size: u64,
    limit: u64,
    token: String,
}

fn append_file(path: &Path) -> io::Result<File> {
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    opts.open(path)
}

impl ServerLog {
    fn open(path: PathBuf, token: String) -> io::Result<Self> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let file = append_file(&path)?;
        let size = file.metadata()?.len();
        Ok(Self {
            path,
            file,
            size,
            limit: MAX_BYTES,
            token,
        })
    }

    fn rotate(&mut self) -> io::Result<()> {
        for n in (1..FILES).rev() {
            let from = if n == 1 {
                self.path.clone()
            } else {
                self.path.with_extension(format!("log.{}", n - 1))
            };
            match fs::rename(from, self.path.with_extension(format!("log.{n}"))) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                result => result?,
            }
        }
        self.file = append_file(&self.path)?;
        self.size = 0;
        Ok(())
    }
}

impl Write for ServerLog {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let mut text = scrub(&String::from_utf8_lossy(bytes), &self.token);
        if text.len() as u64 > self.limit {
            text.truncate(text.floor_char_boundary(self.limit as usize - 1));
            text.push('\n');
        }
        if self.size + text.len() as u64 > self.limit {
            self.rotate()?;
        }
        self.file.write_all(text.as_bytes())?;
        self.size += text.len() as u64;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// Bound memory even when a file has millions of short lines.
pub(crate) fn tail(path: &Path, lines: usize) -> io::Result<Vec<String>> {
    let mut tail = std::collections::VecDeque::with_capacity(lines);
    if lines > 0 {
        let mut opts = OpenOptions::new();
        opts.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.custom_flags(libc::O_NOFOLLOW);
        }
        for line in BufReader::new(opts.open(path)?).lines() {
            if tail.len() == lines {
                tail.pop_front();
            }
            tail.push_back(line?);
        }
    }
    Ok(tail.into())
}

fn scrub(input: &str, owner: &str) -> String {
    let mut text = input.replace(owner, MASK);
    for home in [
        std::env::var_os("HOME").map(PathBuf::from),
        dirs::home_dir(),
    ]
    .into_iter()
    .flatten()
    {
        if let Some(path) = home.to_str().filter(|path| !path.is_empty()) {
            for variant in [
                path.to_owned(),
                path.replace('\\', "/"),
                path.replace('\\', "\\\\"),
            ] {
                text = text.replace(&variant, "<home>");
            }
        }
    }
    text = text.replace(
        |c: char| c.is_control() && !matches!(c, '\n' | '\r' | '\t'),
        "�",
    );

    // Search on an ASCII fold so offsets remain valid for UTF-8 paths. Match
    // suffixes too (CHRO_API_TOKEN, access_token, owner_token, etc.).
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut pos = 0;
    while pos < text.len() {
        let rest = &lower[pos..];
        let prefix = ["github_pat_", "ghp_", "sk-", "xoxb-", "xoxp-"]
            .iter()
            .any(|prefix| rest.starts_with(prefix));
        let value = if prefix {
            Some(rest)
        } else if let Some(value) = rest.strip_prefix("bearer ") {
            Some(value.trim_start())
        } else {
            [
                "token",
                "api_key",
                "api-key",
                "apikey",
                "password",
                "secret",
                "signature",
            ]
            .iter()
            .find_map(|key| {
                rest.strip_prefix(key)?
                    .trim_start_matches(['"', '\'', '\\'])
                    .trim_start()
                    .strip_prefix(['=', ':'])
                    .map(str::trim_start)
            })
        };
        if let Some(value) = value {
            let quote = value.chars().next().filter(|ch| matches!(ch, '"' | '\''));
            let value = value.trim_start_matches(['"', '\'', '\\']);
            let start = text.len() - value.len();
            out.push_str(&text[pos..start]);
            out.push_str(MASK);
            let len = if let Some(quote) = quote {
                // Quoted credentials can contain spaces, commas and escaped quotes.
                let mut escape = false;
                value.find(|ch| {
                    let end = ch == quote && !escape;
                    escape = ch == '\\' && !escape;
                    end
                })
            } else {
                value.find(|c: char| {
                    c.is_whitespace() || matches!(c, '&' | '"' | '\'' | ',' | ')' | '}' | ']')
                })
            };
            pos = start + len.unwrap_or(value.len());
        } else {
            let ch = text[pos..].chars().next().unwrap();
            out.push(ch);
            pos += ch.len_utf8();
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotates_five_private_files_and_returns_the_latest_lines() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logs/server.log");
        let mut log = ServerLog::open(path.clone(), "owner".into()).unwrap();
        log.limit = 4;
        for n in 0..14 {
            log.write_all(format!("{}\n", n % 10).as_bytes()).unwrap();
        }
        assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), FILES);
        assert_eq!(tail(&path, 1).unwrap(), ["3"]);
        assert_eq!(tail(&path.with_extension("log.4"), 2).unwrap(), ["4", "5"]);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
    }

    #[test]
    fn secrets_are_scrubbed_before_the_file_is_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("server.log");
        let mut log = ServerLog::open(path.clone(), "hidden-owner".into()).unwrap();
        log.write_all(b"hidden-owner Bearer hidden-auth ?access_token=hidden-url&ok=yes\nCHRO_API_KEY=hidden-key ghp_hidden sk-hidden xoxb-hidden github_pat_hidden \x01 {\"password\": \"hidden-pass, hidden with spaces\"}\n").unwrap();
        let text = fs::read_to_string(path).unwrap();
        assert!(!text.contains("hidden"));
        assert!(!text.contains('\x01'));
        assert!(text.contains("Bearer <redacted>"));
        assert!(text.contains("&ok=yes"));
    }
}
