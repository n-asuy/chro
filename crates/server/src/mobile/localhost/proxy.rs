//! A per-profile SOCKS5 CONNECT gate. It never resolves names or dials an
//! address from the client. This also covers WebSockets, workers and popups
//! outside the inspected page's CDP session.
use std::{
    io,
    net::{Ipv4Addr, Ipv6Addr},
    sync::{Arc, RwLock},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinSet,
};

pub(super) type Allowed = Arc<RwLock<Vec<u16>>>;

pub(super) async fn start(allowed: Allowed, tasks: &mut JoinSet<()>) -> io::Result<u16> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let port = listener.local_addr()?.port();
    tasks.spawn(async move {
        let mut clients = JoinSet::new();
        loop {
            tokio::select! {
                result = listener.accept(), if clients.len() < 128 => {
                    let Ok((stream, _)) = result else { break };
                    clients.spawn(forward(stream, allowed.clone()));
                }
                _ = clients.join_next(), if !clients.is_empty() => {}
            }
        }
    });
    Ok(port)
}

async fn forward(mut stream: TcpStream, allowed: Allowed) {
    let handshake = connect(&mut stream, &allowed);
    if let Ok(Ok(mut local)) = tokio::time::timeout(Duration::from_secs(5), handshake).await {
        let _ = tokio::io::copy_bidirectional(&mut stream, &mut local).await;
    }
}

async fn connect(stream: &mut TcpStream, allowed: &Allowed) -> io::Result<TcpStream> {
    let denied = || io::Error::from(io::ErrorKind::PermissionDenied);
    let mut greeting = [0; 3];
    stream.read_exact(&mut greeting).await?;
    if greeting != [5, 1, 0] {
        return Err(denied());
    }
    stream.write_all(&[5, 0]).await?;
    let mut request = [0; 4];
    stream.read_exact(&mut request).await?;
    let localhost = match request {
        [5, 1, 0, 1] if stream.read_u32().await? == u32::from(Ipv4Addr::LOCALHOST) => false,
        [5, 1, 0, 3] => {
            let mut name = vec![0; stream.read_u8().await? as usize];
            stream.read_exact(&mut name).await?;
            match name.as_slice() {
                b"localhost" => true,
                b"127.0.0.1" => false,
                _ => return Err(denied()),
            }
        }
        _ => return Err(denied()),
    };
    let port = stream.read_u16().await?;
    if !allowed.read().unwrap().contains(&port) || browser::debug_ports().contains(&port) {
        return Err(denied());
    }
    let socket = match TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await {
        Err(_) if localhost => TcpStream::connect((Ipv6Addr::LOCALHOST, port)).await?,
        other => other?,
    };
    stream.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
    Ok(socket)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn handshake(proxy: u16, host: &str, port: u16) -> bool {
        let mut client = TcpStream::connect((Ipv4Addr::LOCALHOST, proxy))
            .await
            .unwrap();
        client.write_all(&[5, 1, 0]).await.unwrap();
        assert_eq!(client.read_u16().await.unwrap(), 0x0500);
        let mut request = vec![5, 1, 0, 3, host.len() as u8];
        request.extend_from_slice(host.as_bytes());
        request.extend_from_slice(&port.to_be_bytes());
        client.write_all(&request).await.unwrap();
        client
            .read_u16()
            .await
            .is_ok_and(|response| response == 0x0500)
    }

    #[tokio::test]
    async fn only_permitted_loopback_sockets_can_connect() {
        let site = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let port = site.local_addr().unwrap().port();
        let mut tasks = JoinSet::new();
        let allowed: Allowed = Arc::default();
        let proxy = start(allowed.clone(), &mut tasks).await.unwrap();
        assert!(!handshake(proxy, "localhost", port).await);
        allowed.write().unwrap().push(port);
        for host in [
            "localhost.invalid",
            "127.0.0.2",
            "192.0.2.1",
            "localhost@outside",
        ] {
            assert!(!handshake(proxy, host, port).await);
        }
        assert!(handshake(proxy, "localhost", port).await);
        assert!(handshake(proxy, "127.0.0.1", port).await);
    }
}
