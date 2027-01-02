//! Chunked HTTP file upload and token-authenticated file download routes.

use std::io;
use std::sync::Arc;

use axum::Json;
use axum::body::Body;
use axum::extract::{Query, Request, State};
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE, HOST, ORIGIN};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;

use crate::embedded_web::guess_content_type;
use crate::file_transfer::{FileTransferError, TRANSFER_CHUNK_BYTES, read_download_chunk};

use super::security_middleware::{
    constant_time_eq, extract_bearer_token, is_origin_allowed_with_scheme,
};
use super::{AppContext, json_error};

#[derive(Deserialize)]
pub(crate) struct DownloadQuery {
    token: Option<String>,
}

pub(crate) async fn file_download_path_handler(
    State(ctx): State<AppContext>,
    axum::extract::Path(token): axum::extract::Path<String>,
) -> Response {
    serve_file_download(&ctx, Some(token.as_str())).await
}

pub(crate) async fn file_download_handler(
    State(ctx): State<AppContext>,
    Query(query): Query<DownloadQuery>,
) -> Response {
    serve_file_download(&ctx, query.token.as_deref()).await
}

async fn serve_file_download(ctx: &AppContext, raw_token: Option<&str>) -> Response {
    let Some(token) = raw_token.filter(|t| !t.trim().is_empty()) else {
        return json_error(
            StatusCode::NOT_FOUND,
            "invalid_token",
            "Invalid or expired download token",
        );
    };
    let path = match ctx.state.file_transfer.consume_download_token(token) {
        Ok(p) => p,
        Err(FileTransferError::Forbidden { code, message }) => {
            return json_error(StatusCode::FORBIDDEN, code, &message);
        }
        Err(FileTransferError::InvalidToken) => {
            return json_error(
                StatusCode::NOT_FOUND,
                "invalid_token",
                "Invalid or expired download token",
            );
        }
        Err(err) => {
            return json_error(StatusCode::BAD_REQUEST, "download_failed", &err.to_string());
        }
    };

    let open_path = path.clone();
    let store = Arc::clone(&ctx.state.file_transfer);
    let (file, file_len) =
        match tokio::task::spawn_blocking(move || store.open_download_file(&open_path)).await {
            Ok(Ok(res)) => res,
            Ok(Err(FileTransferError::Forbidden { code, message })) => {
                return json_error(StatusCode::FORBIDDEN, code, &message);
            }
            _ => return json_error(StatusCode::NOT_FOUND, "not_found", "File not found"),
        };

    // Single stable file handle streamed sequentially in `256 KiB` chunks with bounded backpressure.
    let (chunk_tx, chunk_rx) = tokio::sync::mpsc::channel::<Result<bytes::Bytes, io::Error>>(4);
    tokio::task::spawn_blocking(move || {
        let mut handle = file;
        let mut buf = vec![0u8; TRANSFER_CHUNK_BYTES];
        loop {
            match read_download_chunk(&mut handle, &mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let chunk = bytes::Bytes::copy_from_slice(&buf[..n]);
                    if chunk_tx.blocking_send(Ok(chunk)).is_err() {
                        break;
                    }
                }
                Err(err) => {
                    let _ = chunk_tx.blocking_send(Err(err));
                    break;
                }
            }
        }
    });

    let stream = futures_util::stream::unfold(chunk_rx, |mut rx| async move {
        rx.recv().await.map(|item| (item, rx))
    });

    let content_type = guess_content_type(&path);
    let mut resp = Response::new(Body::from_stream(stream));
    resp.headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    if let Ok(len_val) = HeaderValue::from_str(&file_len.to_string()) {
        resp.headers_mut()
            .insert(axum::http::header::CONTENT_LENGTH, len_val);
    }
    if let Some(name) = path.file_name().and_then(|n| n.to_str())
        && let Ok(val) = HeaderValue::from_str(&format!(
            "attachment; filename=\"{}\"",
            name.replace('"', "")
        ))
    {
        resp.headers_mut().insert(CONTENT_DISPOSITION, val);
    }
    resp
}

pub(crate) async fn file_upload_handler(State(ctx): State<AppContext>, req: Request) -> Response {
    let headers = req.headers().clone();
    let host = headers.get(HOST).and_then(|v| v.to_str().ok());
    let forwarded_proto = headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok());
    if let Some(origin) = headers.get(ORIGIN).and_then(|v| v.to_str().ok())
        && !is_origin_allowed_with_scheme(
            origin,
            host,
            forwarded_proto,
            &ctx.config.allowed_origins,
        )
    {
        return json_error(
            StatusCode::FORBIDDEN,
            "origin_not_allowed",
            "Origin not allowed",
        );
    }
    if let Some(expected) = ctx.config.bearer_token.as_deref() {
        let valid = extract_bearer_token(&headers)
            .is_some_and(|supplied| constant_time_eq(expected.as_bytes(), supplied.as_bytes()));
        if !valid {
            return json_error(
                StatusCode::UNAUTHORIZED,
                "unauthorized",
                "Bearer token required",
            );
        }
    }
    let file_name = headers
        .get("x-file-name")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("upload.bin")
        .to_owned();
    let mime_type = headers
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/octet-stream")
        .to_owned();
    let declared_size = headers
        .get(axum::http::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok());

    let store_begin = Arc::clone(&ctx.state.file_transfer);
    let mut handle = match tokio::task::spawn_blocking(move || {
        store_begin.begin_stream_upload(&file_name, &mime_type, declared_size)
    })
    .await
    {
        Ok(Ok(h)) => h,
        Ok(Err(FileTransferError::Forbidden { code, message })) => {
            return json_error(StatusCode::FORBIDDEN, code, &message);
        }
        Ok(Err(FileTransferError::TooLarge { .. })) => {
            return json_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "file_too_large",
                "Uploaded file exceeds maximum allowed size",
            );
        }
        Ok(Err(err)) => {
            return json_error(StatusCode::BAD_REQUEST, "upload_failed", &err.to_string());
        }
        Err(_) => {
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                "Upload initialization task failed",
            );
        }
    };

    // Stream request body sequentially in `<= 256 KiB` slices into the single open temp handle.
    use futures_util::StreamExt;
    let mut body_stream = req.into_body().into_data_stream();
    while let Some(next_chunk) = body_stream.next().await {
        let bytes = match next_chunk {
            Ok(b) => b,
            Err(err) => {
                handle.abort();
                return json_error(
                    StatusCode::BAD_REQUEST,
                    "upload_failed",
                    &format!("Failed to read upload stream: {err}"),
                );
            }
        };
        if bytes.is_empty() {
            continue;
        }
        let write_res = tokio::task::spawn_blocking(move || {
            let res = handle.write_chunk(&bytes);
            (handle, res)
        })
        .await;
        match write_res {
            Ok((returned, Ok(()))) => {
                handle = returned;
            }
            Ok((_, Err(FileTransferError::TooLarge { .. }))) => {
                return json_error(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "file_too_large",
                    "Uploaded file exceeds maximum allowed size",
                );
            }
            Ok((_, Err(FileTransferError::Forbidden { code, message }))) => {
                return json_error(StatusCode::FORBIDDEN, code, &message);
            }
            Ok((_, Err(err))) => {
                return json_error(StatusCode::BAD_REQUEST, "upload_failed", &err.to_string());
            }
            Err(_) => {
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    "Upload write task failed",
                );
            }
        }
    }

    let store_finish = Arc::clone(&ctx.state.file_transfer);
    match tokio::task::spawn_blocking(move || handle.finish(store_finish.guard())).await {
        Ok(Ok(record)) => (StatusCode::OK, Json(record)).into_response(),
        Ok(Err(FileTransferError::Forbidden { code, message })) => {
            json_error(StatusCode::FORBIDDEN, code, &message)
        }
        Ok(Err(FileTransferError::TooLarge { .. })) => json_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "file_too_large",
            "Uploaded file exceeds maximum allowed size",
        ),
        Ok(Err(err)) => json_error(StatusCode::BAD_REQUEST, "upload_failed", &err.to_string()),
        Err(_) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal_error",
            "Upload completion task failed",
        ),
    }
}
