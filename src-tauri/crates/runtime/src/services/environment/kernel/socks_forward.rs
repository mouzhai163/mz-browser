//! 环境的本地代理转发。
//!
//! 两种情况用到：
//! - Firefox 环境：它不能从偏好项里读代理账号密码（SOCKS5 认证完全不支持，HTTP 代理认证会弹窗），
//!   所以浏览器只连本机的一个无认证 SOCKS5 端口，由这里带上账号密码连到真正的代理。
//!   直连环境也走这里（上游为直连），这样运行中切换代理不需要重启浏览器。
//! - 链式代理（Chromium 和 Firefox 都用）：先连前置节点，再经它连环境的代理 IP。
//!
//! 任何一跳连不上都直接失败，绝不改用直连。域名由最后一跳代理解析（浏览器开着远程 DNS），
//! 代理 IP 的域名由前置节点解析，本机 DNS 不会泄露访问的网站。
//! 只支持 TCP（CONNECT）；UDP 请求会被拒绝。

use base64::Engine;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;
use tokio::task::JoinHandle;

/// 连上游（所有跳加起来）最多等多久
const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Upstream {
    Direct,
    /// `tls`：https 代理，和代理之间先建立 TLS
    Http { host: String, port: u16, auth: Option<(String, String)>, tls: bool },
    Socks5 { host: String, port: u16, auth: Option<(String, String)> },
    /// 链式代理：先连 `front`，再经它连 `exit`
    Chain { front: Box<Upstream>, exit: Box<Upstream> },
}

impl Upstream {
    /// 解析运行时收到的代理配置（server 形如 `socks5://host:port`，账号按 server 存）
    pub fn from_proxy(
        proxy: Option<&super::types::BrowserProxyConfigPayload>,
    ) -> Result<Self, String> {
        let Some(proxy) = proxy else { return Ok(Self::Direct) };
        if let Some(front) = proxy.front.as_deref() {
            if front.front.is_some() {
                return Err("前置节点不能再有前置节点".to_string());
            }
            let exit = super::types::BrowserProxyConfigPayload { front: None, ..proxy.clone() };
            return Ok(Self::Chain {
                front: Box::new(Self::from_proxy(Some(front))?),
                exit: Box::new(Self::from_proxy(Some(&exit))?),
            });
        }
        let (scheme, rest) = proxy
            .server
            .split_once("://")
            .ok_or_else(|| format!("代理地址无效：{}", proxy.server))?;
        let (host, port) = rest
            .rsplit_once(':')
            .ok_or_else(|| format!("代理地址缺少端口：{}", proxy.server))?;
        let host = host.trim_start_matches('[').trim_end_matches(']').to_string();
        let port: u16 = port.parse().map_err(|_| format!("代理端口无效：{}", proxy.server))?;
        let auth = proxy
            .auth
            .as_ref()
            .and_then(|auth| auth.get(&proxy.server))
            .map(|auth| (auth.username.clone(), auth.password.clone()));
        match scheme.to_ascii_lowercase().as_str() {
            "http" => Ok(Self::Http { host, port, auth, tls: false }),
            "https" => Ok(Self::Http { host, port, auth, tls: true }),
            "socks5" => Ok(Self::Socks5 { host, port, auth }),
            other => Err(format!("暂不支持 {other} 代理")),
        }
    }
}

pub struct Forwarder {
    pub port: u16,
    /// 每条连接都盯着它：上游换了或转发器关了，旧连接马上断开
    upstream: watch::Sender<Upstream>,
    task: JoinHandle<()>,
}

impl Forwarder {
    pub async fn start(upstream: Upstream) -> Result<Self, String> {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .map_err(|error| format!("本地代理端口启动失败：{error}"))?;
        let port = listener.local_addr().map_err(|error| error.to_string())?.port();
        let (upstream, current) = watch::channel(upstream);
        let task = tokio::spawn(async move {
            loop {
                let Ok((client, _)) = listener.accept().await else { continue };
                let mut current = current.clone();
                tokio::spawn(async move {
                    let upstream = current.borrow_and_update().clone();
                    tokio::select! {
                        _ = handle(client, upstream) => {}
                        _ = current.changed() => {}
                    }
                });
            }
        });
        Ok(Self { port, upstream, task })
    }

    /// 换上游。已经建立的连接会断开重连，不然长连接会一直留在旧出口；没有变化时不动
    pub async fn set_upstream(&self, upstream: Upstream) {
        self.upstream.send_if_modified(|current| {
            let changed = *current != upstream;
            *current = upstream;
            changed
        });
    }
}

impl Drop for Forwarder {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn handle(mut client: TcpStream, upstream: Upstream) -> std::io::Result<()> {
    // 问候：只接受“无需认证”
    let mut head = [0u8; 2];
    client.read_exact(&mut head).await?;
    if head[0] != 5 {
        return Ok(());
    }
    let mut methods = vec![0u8; head[1] as usize];
    client.read_exact(&mut methods).await?;
    if !methods.contains(&0) {
        client.write_all(&[5, 0xff]).await?;
        return Ok(());
    }
    client.write_all(&[5, 0]).await?;

    let mut request = [0u8; 4];
    client.read_exact(&mut request).await?;
    let host = match request[3] {
        1 => {
            let mut ip = [0u8; 4];
            client.read_exact(&mut ip).await?;
            std::net::Ipv4Addr::from(ip).to_string()
        }
        3 => {
            let mut len = [0u8; 1];
            client.read_exact(&mut len).await?;
            let mut name = vec![0u8; len[0] as usize];
            client.read_exact(&mut name).await?;
            String::from_utf8_lossy(&name).into_owned()
        }
        4 => {
            let mut ip = [0u8; 16];
            client.read_exact(&mut ip).await?;
            std::net::Ipv6Addr::from(ip).to_string()
        }
        _ => {
            client.write_all(&[5, 8, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
            return Ok(());
        }
    };
    let mut port = [0u8; 2];
    client.read_exact(&mut port).await?;
    let port = u16::from_be_bytes(port);
    // 只支持 CONNECT。先把请求读完再拒绝，不然对方收到的是连接重置而不是拒绝码
    if request[1] != 1 {
        client.write_all(&[5, 7, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        return Ok(());
    }

    let connected = tokio::time::timeout(CONNECT_TIMEOUT, connect_upstream(&upstream, &host, port)).await;
    let mut remote = match connected {
        Ok(Ok(remote)) => remote,
        Ok(Err(_)) | Err(_) => {
            // 上游连不上就失败，绝不改用直连
            client.write_all(&[5, 1, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
            return Ok(());
        }
    };
    client.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
    tokio::io::copy_bidirectional(&mut client, &mut remote).await?;
    Ok(())
}

fn authority(host: &str, port: u16) -> String {
    if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") }
}

trait Tunnel: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Tunnel for T {}
type BoxTunnel = Box<dyn Tunnel>;

async fn connect_upstream(upstream: &Upstream, host: &str, port: u16) -> std::io::Result<BoxTunnel> {
    match upstream {
        Upstream::Direct => Ok(Box::new(TcpStream::connect(authority(host, port)).await?)),
        Upstream::Chain { front, exit } => {
            let (exit_host, exit_port) = exit.address()?;
            let front_host = front.address()?;
            let stream = TcpStream::connect(authority(front_host.0, front_host.1)).await?;
            let stream = front.open_tunnel(Box::new(stream), exit_host, exit_port).await?;
            exit.open_tunnel(stream, host, port).await
        }
        single => {
            let (proxy_host, proxy_port) = single.address()?;
            let stream = TcpStream::connect(authority(proxy_host, proxy_port)).await?;
            single.open_tunnel(Box::new(stream), host, port).await
        }
    }
}

impl Upstream {
    fn address(&self) -> std::io::Result<(&str, u16)> {
        match self {
            Self::Http { host, port, .. } | Self::Socks5 { host, port, .. } => Ok((host, *port)),
            Self::Direct | Self::Chain { .. } => Err(std::io::Error::other("链式代理的每一跳都必须是代理")),
        }
    }

    /// `stream` 已经连到这个代理：握手并让它连到 `host:port`
    async fn open_tunnel(&self, stream: BoxTunnel, host: &str, port: u16) -> std::io::Result<BoxTunnel> {
        match self {
            Self::Http { host: proxy_host, auth, tls, .. } => {
                let mut stream = if *tls { wrap_tls(stream, proxy_host).await? } else { stream };
                http_connect(&mut stream, auth.as_ref(), host, port).await?;
                Ok(stream)
            }
            Self::Socks5 { auth, .. } => {
                let mut stream = stream;
                socks5_connect(&mut stream, auth.as_ref(), host, port).await?;
                Ok(stream)
            }
            Self::Direct | Self::Chain { .. } => Err(std::io::Error::other("链式代理的每一跳都必须是代理")),
        }
    }
}

/// https 代理：校验代理的证书，和 Chromium 一致
async fn wrap_tls(stream: BoxTunnel, host: &str) -> std::io::Result<BoxTunnel> {
    let connector = native_tls::TlsConnector::new().map_err(std::io::Error::other)?;
    let stream = tokio_native_tls::TlsConnector::from(connector)
        .connect(host, stream)
        .await
        .map_err(std::io::Error::other)?;
    Ok(Box::new(stream))
}

async fn http_connect(
    stream: &mut BoxTunnel,
    auth: Option<&(String, String)>,
    host: &str,
    port: u16,
) -> std::io::Result<()> {
    let target = authority(host, port);
    let mut request = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n");
    if let Some((username, password)) = auth {
        let token = base64::engine::general_purpose::STANDARD.encode(format!("{username}:{password}"));
        request.push_str(&format!("Proxy-Authorization: Basic {token}\r\n"));
    }
    request.push_str("\r\n");
    stream.write_all(request.as_bytes()).await?;
    stream.flush().await?;
    // 读到响应头结束为止；代理在 200 之后、我们发数据之前不会再发别的
    let mut response = Vec::with_capacity(256);
    let mut byte = [0u8; 1];
    while !response.ends_with(b"\r\n\r\n") {
        if response.len() > 16 * 1024 || stream.read(&mut byte).await? == 0 {
            return Err(std::io::Error::other("代理响应无效"));
        }
        response.push(byte[0]);
    }
    let status_line = String::from_utf8_lossy(&response);
    let ok = status_line.split_whitespace().nth(1).is_some_and(|code| code == "200");
    if ok { Ok(()) } else { Err(std::io::Error::other("代理拒绝了连接")) }
}

async fn socks5_connect(
    stream: &mut BoxTunnel,
    auth: Option<&(String, String)>,
    host: &str,
    port: u16,
) -> std::io::Result<()> {
    if auth.is_some() {
        stream.write_all(&[5, 2, 0, 2]).await?;
    } else {
        stream.write_all(&[5, 1, 0]).await?;
    }
    stream.flush().await?;
    let mut choice = [0u8; 2];
    stream.read_exact(&mut choice).await?;
    match (choice[1], auth) {
        (0, _) => {}
        (2, Some((username, password))) => {
            let mut message = vec![1, username.len() as u8];
            message.extend_from_slice(username.as_bytes());
            message.push(password.len() as u8);
            message.extend_from_slice(password.as_bytes());
            stream.write_all(&message).await?;
            stream.flush().await?;
            let mut status = [0u8; 2];
            stream.read_exact(&mut status).await?;
            if status[1] != 0 {
                return Err(std::io::Error::other("SOCKS5 代理认证失败"));
            }
        }
        _ => return Err(std::io::Error::other("SOCKS5 代理不接受认证方式")),
    }
    let mut request = vec![5, 1, 0, 3, host.len() as u8];
    request.extend_from_slice(host.as_bytes());
    request.extend_from_slice(&port.to_be_bytes());
    stream.write_all(&request).await?;
    stream.flush().await?;
    let mut reply = [0u8; 4];
    stream.read_exact(&mut reply).await?;
    if reply[1] != 0 {
        return Err(std::io::Error::other("SOCKS5 代理拒绝了连接"));
    }
    let skip = match reply[3] {
        1 => 4 + 2,
        4 => 16 + 2,
        3 => {
            let mut len = [0u8; 1];
            stream.read_exact(&mut len).await?;
            len[0] as usize + 2
        }
        _ => return Err(std::io::Error::other("SOCKS5 代理响应无效")),
    };
    let mut rest = vec![0u8; skip];
    stream.read_exact(&mut rest).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::services::environment::kernel::types::{BrowserProxyAuthPayload, BrowserProxyConfigPayload};

    async fn socks_connect(port: u16, host: &str, target_port: u16) -> TcpStream {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        stream.write_all(&[5, 1, 0]).await.unwrap();
        let mut reply = [0u8; 2];
        stream.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply, [5, 0]);
        let mut request = vec![5, 1, 0, 3, host.len() as u8];
        request.extend_from_slice(host.as_bytes());
        request.extend_from_slice(&target_port.to_be_bytes());
        stream.write_all(&request).await.unwrap();
        let mut reply = [0u8; 10];
        stream.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply[1], 0, "SOCKS5 reply code");
        stream
    }

    #[tokio::test]
    async fn direct_upstream_relays_bytes() {
        let echo = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let echo_port = echo.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut socket, _) = echo.accept().await.unwrap();
            let mut buf = [0u8; 5];
            socket.read_exact(&mut buf).await.unwrap();
            socket.write_all(&buf).await.unwrap();
        });
        let forwarder = Forwarder::start(Upstream::Direct).await.unwrap();
        let mut stream = socks_connect(forwarder.port, "127.0.0.1", echo_port).await;
        stream.write_all(b"hello").await.unwrap();
        let mut buf = [0u8; 5];
        stream.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"hello");
    }

    #[tokio::test]
    async fn http_upstream_sends_connect_with_basic_auth() {
        let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_port = proxy.local_addr().unwrap().port();
        let seen = tokio::spawn(async move {
            let (mut socket, _) = proxy.accept().await.unwrap();
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.ends_with(b"\r\n\r\n") {
                socket.read_exact(&mut byte).await.unwrap();
                head.push(byte[0]);
            }
            socket.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await.unwrap();
            let mut buf = [0u8; 2];
            socket.read_exact(&mut buf).await.unwrap();
            socket.write_all(b"ok").await.unwrap();
            String::from_utf8(head).unwrap()
        });
        let upstream = Upstream::Http {
            host: "127.0.0.1".into(),
            port: proxy_port,
            auth: Some(("user".into(), "pa:ss".into())),
            tls: false,
        };
        let forwarder = Forwarder::start(upstream).await.unwrap();
        let mut stream = socks_connect(forwarder.port, "example.com", 443).await;
        stream.write_all(b"hi").await.unwrap();
        let mut buf = [0u8; 2];
        stream.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"ok");
        let head = seen.await.unwrap();
        assert!(head.starts_with("CONNECT example.com:443 HTTP/1.1\r\n"));
        // base64("user:pa:ss")
        assert!(head.contains("Proxy-Authorization: Basic dXNlcjpwYTpzcw==\r\n"));
    }

    #[tokio::test]
    async fn a_dead_upstream_fails_instead_of_going_direct() {
        let unused = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dead_port = unused.local_addr().unwrap().port();
        drop(unused);
        let forwarder = Forwarder::start(Upstream::Socks5 { host: "127.0.0.1".into(), port: dead_port, auth: None })
            .await
            .unwrap();
        let mut stream = TcpStream::connect(("127.0.0.1", forwarder.port)).await.unwrap();
        stream.write_all(&[5, 1, 0]).await.unwrap();
        let mut reply = [0u8; 2];
        stream.read_exact(&mut reply).await.unwrap();
        stream.write_all(&[5, 1, 0, 3, 11]).await.unwrap();
        stream.write_all(b"example.com").await.unwrap();
        stream.write_all(&443u16.to_be_bytes()).await.unwrap();
        let mut reply = [0u8; 10];
        stream.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply[1], 1);
    }

    #[test]
    fn proxy_payloads_become_upstreams() {
        let payload = BrowserProxyConfigPayload {
            mode: "fixed_servers".into(),
            server: "socks5://1.2.3.4:1080".into(),
            bypass_list: None,
            auth: Some(std::collections::HashMap::from([(
                "socks5://1.2.3.4:1080".to_string(),
                BrowserProxyAuthPayload { username: "u".into(), password: "p".into() },
            )])),
            front: None,
        };
        assert_eq!(
            Upstream::from_proxy(Some(&payload)).unwrap(),
            Upstream::Socks5 { host: "1.2.3.4".into(), port: 1080, auth: Some(("u".into(), "p".into())) }
        );
        assert_eq!(Upstream::from_proxy(None).unwrap(), Upstream::Direct);
        let https = BrowserProxyConfigPayload { server: "https://h:1".into(), auth: None, ..payload.clone() };
        assert_eq!(
            Upstream::from_proxy(Some(&https)).unwrap(),
            Upstream::Http { host: "h".into(), port: 1, auth: None, tls: true }
        );
        let unknown = BrowserProxyConfigPayload { server: "ssh://h:1".into(), auth: None, ..payload.clone() };
        assert!(Upstream::from_proxy(Some(&unknown)).is_err());

        let front = BrowserProxyConfigPayload { server: "http://127.0.0.1:17601".into(), auth: None, ..payload.clone() };
        let chained = BrowserProxyConfigPayload { front: Some(Box::new(front.clone())), ..payload.clone() };
        match Upstream::from_proxy(Some(&chained)).unwrap() {
            Upstream::Chain { front, exit } => {
                assert_eq!(*front, Upstream::Http { host: "127.0.0.1".into(), port: 17601, auth: None, tls: false });
                assert!(matches!(*exit, Upstream::Socks5 { auth: Some(_), .. }));
            }
            other => panic!("{other:?}"),
        }
        let nested = BrowserProxyConfigPayload { front: Some(Box::new(chained)), ..payload };
        assert!(Upstream::from_proxy(Some(&nested)).is_err());
    }

    /// 真的会转发的 HTTP 代理，记下收到的 CONNECT 目标
    async fn http_proxy() -> (u16, Arc<std::sync::Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let log = seen.clone();
        tokio::spawn(async move {
            while let Ok((mut client, _)) = listener.accept().await {
                let log = log.clone();
                tokio::spawn(async move {
                    let mut head = Vec::new();
                    let mut byte = [0u8; 1];
                    while !head.ends_with(b"\r\n\r\n") {
                        if client.read(&mut byte).await.unwrap_or(0) == 0 {
                            return;
                        }
                        head.push(byte[0]);
                    }
                    let target = String::from_utf8(head).unwrap().split_whitespace().nth(1).unwrap().to_string();
                    log.lock().unwrap().push(target.clone());
                    // 和 Mihomo 一样先回 200 再去连，连不上就断开
                    client.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await.unwrap();
                    if let Ok(mut remote) = TcpStream::connect(target).await {
                        let _ = tokio::io::copy_bidirectional(&mut client, &mut remote).await;
                    }
                });
            }
        });
        (port, seen)
    }

    async fn echo_server() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let (mut read, mut write) = socket.split();
                    let _ = tokio::io::copy(&mut read, &mut write).await;
                });
            }
        });
        port
    }

    async fn reply_code(port: u16, host: &str, target_port: u16) -> u8 {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        stream.write_all(&[5, 1, 0]).await.unwrap();
        let mut reply = [0u8; 2];
        stream.read_exact(&mut reply).await.unwrap();
        let mut request = vec![5, 1, 0, 3, host.len() as u8];
        request.extend_from_slice(host.as_bytes());
        request.extend_from_slice(&target_port.to_be_bytes());
        stream.write_all(&request).await.unwrap();
        let mut reply = [0u8; 10];
        stream.read_exact(&mut reply).await.unwrap();
        reply[1]
    }

    fn http(port: u16) -> Box<Upstream> {
        Box::new(Upstream::Http { host: "127.0.0.1".into(), port, auth: None, tls: false })
    }

    #[tokio::test]
    async fn a_chain_reaches_the_target_only_through_both_hops() {
        let echo = echo_server().await;
        let (front, front_seen) = http_proxy().await;
        // 第二跳用我们自己的转发器当 SOCKS5 代理
        let exit = Forwarder::start(Upstream::Direct).await.unwrap();
        let chain = Forwarder::start(Upstream::Chain {
            front: http(front),
            exit: Box::new(Upstream::Socks5 { host: "127.0.0.1".into(), port: exit.port, auth: None }),
        })
        .await
        .unwrap();
        let mut stream = socks_connect(chain.port, "127.0.0.1", echo).await;
        stream.write_all(b"hello").await.unwrap();
        let mut buf = [0u8; 5];
        stream.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"hello");
        // 前置节点只看到代理 IP，看不到访问的网站
        assert_eq!(*front_seen.lock().unwrap(), [format!("127.0.0.1:{}", exit.port)]);

        let (exit, exit_seen) = http_proxy().await;
        let chain = Forwarder::start(Upstream::Chain { front: http(front), exit: http(exit) }).await.unwrap();
        let mut stream = socks_connect(chain.port, "127.0.0.1", echo).await;
        stream.write_all(b"again").await.unwrap();
        stream.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"again");
        assert_eq!(*exit_seen.lock().unwrap(), [format!("127.0.0.1:{echo}")]);
    }

    #[tokio::test]
    async fn a_broken_hop_fails_and_never_skips_to_the_next_one() {
        let echo = echo_server().await;
        let unused = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dead = unused.local_addr().unwrap().port();
        drop(unused);
        let (alive, seen) = http_proxy().await;

        // 前置节点没开：不能直接去连代理 IP
        let chain = Forwarder::start(Upstream::Chain { front: http(dead), exit: http(alive) }).await.unwrap();
        assert_eq!(reply_code(chain.port, "127.0.0.1", echo).await, 1);
        assert!(seen.lock().unwrap().is_empty());

        // 代理 IP 不通：不能从前置节点直接去网站
        let chain = Forwarder::start(Upstream::Chain { front: http(alive), exit: http(dead) }).await.unwrap();
        assert_eq!(reply_code(chain.port, "127.0.0.1", echo).await, 1);
        assert_eq!(*seen.lock().unwrap(), [format!("127.0.0.1:{dead}")]);
    }

    #[tokio::test]
    async fn udp_requests_are_refused() {
        let forwarder = Forwarder::start(Upstream::Direct).await.unwrap();
        let mut stream = TcpStream::connect(("127.0.0.1", forwarder.port)).await.unwrap();
        stream.write_all(&[5, 1, 0]).await.unwrap();
        let mut reply = [0u8; 2];
        stream.read_exact(&mut reply).await.unwrap();
        stream.write_all(&[5, 3, 0, 1, 0, 0, 0, 0, 0, 0]).await.unwrap();
        let mut reply = [0u8; 10];
        stream.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply[1], 7);
    }

    /// 换了代理以后，页面里还开着的长连接不能继续走旧出口；没换时不能打断
    #[tokio::test]
    async fn switching_the_upstream_closes_open_tunnels() {
        let target = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let target_port = target.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let (mut stream, _) = target.accept().await.unwrap();
                tokio::spawn(async move {
                    let (mut read, mut write) = stream.split();
                    let _ = tokio::io::copy(&mut read, &mut write).await;
                });
            }
        });
        let forwarder = Forwarder::start(Upstream::Direct).await.unwrap();
        let mut open = socks_connect(forwarder.port, "127.0.0.1", target_port).await;

        forwarder.set_upstream(Upstream::Direct).await;
        open.write_all(b"ping").await.unwrap();
        let mut echo = [0u8; 4];
        open.read_exact(&mut echo).await.unwrap();
        assert_eq!(&echo, b"ping");

        let dead = Upstream::Http { host: "127.0.0.1".into(), port: 1, auth: None, tls: false };
        forwarder.set_upstream(dead).await;
        let closed = tokio::time::timeout(std::time::Duration::from_secs(5), open.read(&mut echo)).await;
        assert!(matches!(closed.expect("the old tunnel must close"), Ok(0) | Err(_)));
    }
}
