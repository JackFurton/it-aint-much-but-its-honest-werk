use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;

async fn start() -> SocketAddr {
    // Port 0 lets the OS pick a free port, so tests can run in parallel.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(werkv::serve(listener));
    addr
}

async fn expect(conn: &mut TcpStream, reply: &[u8]) {
    let mut got = vec![0; reply.len()];
    // A missing reply would otherwise hang the test forever instead of failing it.
    timeout(Duration::from_secs(5), conn.read_exact(&mut got))
        .await
        .expect("timed out waiting for reply")
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&got),
        String::from_utf8_lossy(reply)
    );
}

fn command(args: &[&str]) -> Vec<u8> {
    let mut out = format!("*{}\r\n", args.len()).into_bytes();
    for arg in args {
        out.extend_from_slice(format!("${}\r\n{arg}\r\n", arg.len()).as_bytes());
    }
    out
}

#[tokio::test]
async fn pipelined_commands_get_replies_in_order() {
    let mut conn = TcpStream::connect(start().await).await.unwrap();

    let mut batch = command(&["SET", "a", "1"]);
    batch.extend(command(&["GET", "a"]));
    batch.extend(command(&["GET", "missing"]));
    conn.write_all(&batch).await.unwrap();

    expect(&mut conn, b"+OK\r\n$1\r\n1\r\n$-1\r\n").await;
}

#[tokio::test]
async fn frame_split_across_many_writes() {
    let mut conn = TcpStream::connect(start().await).await.unwrap();
    conn.set_nodelay(true).unwrap();

    for byte in command(&["SET", "key", "value"]) {
        conn.write_all(&[byte]).await.unwrap();
        conn.flush().await.unwrap();
    }
    expect(&mut conn, b"+OK\r\n").await;
}

#[tokio::test]
async fn state_is_shared_across_connections() {
    let addr = start().await;
    let mut writer = TcpStream::connect(addr).await.unwrap();
    let mut reader = TcpStream::connect(addr).await.unwrap();

    writer
        .write_all(&command(&["SET", "k", "v"]))
        .await
        .unwrap();
    expect(&mut writer, b"+OK\r\n").await;
    reader.write_all(&command(&["GET", "k"])).await.unwrap();
    expect(&mut reader, b"$1\r\nv\r\n").await;
}

#[tokio::test]
async fn disconnect_mid_frame_leaves_server_healthy() {
    let addr = start().await;
    {
        let mut conn = TcpStream::connect(addr).await.unwrap();
        conn.write_all(b"*2\r\n$3\r\nGET\r\n$5\r\nhal")
            .await
            .unwrap();
    }

    let mut conn = TcpStream::connect(addr).await.unwrap();
    conn.write_all(&command(&["PING"])).await.unwrap();
    expect(&mut conn, b"+PONG\r\n").await;
}

#[tokio::test]
async fn protocol_error_replies_then_closes() {
    let mut conn = TcpStream::connect(start().await).await.unwrap();
    conn.write_all(b"?nonsense\r\n").await.unwrap();

    let mut reply = Vec::new();
    conn.read_to_end(&mut reply).await.unwrap();
    assert!(reply.starts_with(b"-ERR Protocol error"), "{reply:?}");
}
