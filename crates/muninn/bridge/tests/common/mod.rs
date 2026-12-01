use std::net::SocketAddr;
use std::sync::Arc;

use axum::body::{to_bytes, Body};
use axum::http::header::{CONNECTION, CONTENT_LENGTH, HOST, TRANSFER_ENCODING};
use axum::http::{Request, Response};
use muninn_bridge::{BridgeHttpConfig, BridgeState};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

pub async fn send_request(
    config: BridgeHttpConfig,
    state: Arc<BridgeState>,
    request: Request<Body>,
) -> Response<Body> {
    let bridge = config
        .bind(state)
        .await
        .expect("test bridge configuration should be valid");
    let address = bridge
        .local_addr()
        .expect("bound test bridge should have a local address");
    let server = tokio::spawn(bridge.serve());
    let response = send_http_request(address, request).await;
    server.abort();
    let _ = server.await;
    response
}

async fn send_http_request(address: SocketAddr, request: Request<Body>) -> Response<Body> {
    let (parts, body) = request.into_parts();
    let path = parts
        .uri
        .path_and_query()
        .map_or("/", |path_and_query| path_and_query.as_str());
    let body = to_bytes(body, usize::MAX)
        .await
        .expect("test request body should be readable");
    let mut request_head = format!(
        "{} {} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n",
        parts.method, path
    );
    for (name, value) in &parts.headers {
        if name == HOST || name == CONNECTION {
            continue;
        }
        request_head.push_str(&format!(
            "{name}: {}\r\n",
            value
                .to_str()
                .expect("test request header should be valid UTF-8")
        ));
    }
    if !parts.headers.contains_key(CONTENT_LENGTH) {
        request_head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    request_head.push_str("\r\n");

    let mut stream = TcpStream::connect(address)
        .await
        .expect("test bridge should accept loopback connections");
    stream
        .write_all(request_head.as_bytes())
        .await
        .expect("test request headers should be writable");
    stream
        .write_all(&body)
        .await
        .expect("test request body should be writable");

    let response = read_response(&mut stream).await;
    parse_response(&response)
}

async fn read_response(stream: &mut TcpStream) -> Vec<u8> {
    let mut response = Vec::new();
    let mut buffer = [0; 1024];
    loop {
        if response_is_complete(&response) {
            return response;
        }
        let read = stream
            .read(&mut buffer)
            .await
            .expect("test response should be readable");
        if read == 0 {
            return response;
        }
        response.extend_from_slice(&buffer[..read]);
    }
}

fn response_is_complete(response: &[u8]) -> bool {
    let Some(header_end) = response.windows(4).position(|window| window == b"\r\n\r\n") else {
        return false;
    };
    let Ok(header) = std::str::from_utf8(&response[..header_end]) else {
        return false;
    };
    let mut lines = header.split("\r\n");
    let Some(status) = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|status| status.parse::<u16>().ok())
    else {
        return false;
    };
    if (100..200).contains(&status) || status == 204 || status == 304 {
        return true;
    }

    let mut content_length = None;
    let mut is_chunked = false;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.eq_ignore_ascii_case(CONTENT_LENGTH.as_str()) {
            content_length = value.trim().parse::<usize>().ok();
        } else if name.eq_ignore_ascii_case(TRANSFER_ENCODING.as_str()) {
            is_chunked = value
                .split(',')
                .any(|encoding| encoding.trim().eq_ignore_ascii_case("chunked"));
        }
    }
    let body = &response[header_end + 4..];
    if let Some(content_length) = content_length {
        body.len() >= content_length
    } else if is_chunked {
        chunked_body_is_complete(body)
    } else {
        false
    }
}

fn chunked_body_is_complete(mut body: &[u8]) -> bool {
    loop {
        let Some(line_end) = body.windows(2).position(|window| window == b"\r\n") else {
            return false;
        };
        let Ok(size) = std::str::from_utf8(&body[..line_end]) else {
            return false;
        };
        let Some(size) = size
            .split(';')
            .next()
            .and_then(|size| usize::from_str_radix(size.trim(), 16).ok())
        else {
            return false;
        };
        body = &body[line_end + 2..];
        if size == 0 {
            return body.starts_with(b"\r\n")
                || body.windows(4).any(|window| window == b"\r\n\r\n");
        }
        if body.len() < size + 2 {
            return false;
        }
        body = &body[size + 2..];
    }
}

fn parse_response(response: &[u8]) -> Response<Body> {
    let header_end = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("test response should contain an HTTP header terminator");
    let header = std::str::from_utf8(&response[..header_end])
        .expect("test response headers should be valid UTF-8");
    let mut lines = header.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .expect("test response should contain a status code")
        .parse::<u16>()
        .expect("test response status should be numeric");
    let mut builder = Response::builder().status(status);
    let mut is_chunked = false;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let value = value.trim();
        if name.eq_ignore_ascii_case(TRANSFER_ENCODING.as_str()) {
            is_chunked = value
                .split(',')
                .any(|encoding| encoding.trim().eq_ignore_ascii_case("chunked"));
        }
        builder = builder.header(name.trim(), value);
    }
    let body = &response[header_end + 4..];
    let body = if is_chunked {
        decode_chunked(body)
    } else {
        body.to_vec()
    };
    builder
        .body(Body::from(body))
        .expect("test response should be valid HTTP")
}

fn decode_chunked(mut body: &[u8]) -> Vec<u8> {
    let mut decoded = Vec::new();
    loop {
        let line_end = body
            .windows(2)
            .position(|window| window == b"\r\n")
            .expect("chunk should have a size line");
        let size = std::str::from_utf8(&body[..line_end])
            .expect("chunk size should be valid UTF-8")
            .split(';')
            .next()
            .expect("chunk size should be present")
            .trim();
        let size = usize::from_str_radix(size, 16).expect("chunk size should be hexadecimal");
        body = &body[line_end + 2..];
        if size == 0 {
            break;
        }
        assert!(
            body.len() >= size + 2,
            "chunk should contain its full payload"
        );
        decoded.extend_from_slice(&body[..size]);
        body = &body[size + 2..];
    }
    decoded
}
