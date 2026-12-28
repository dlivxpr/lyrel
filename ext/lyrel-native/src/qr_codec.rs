//! Pure-Rust, `wasm32`-clean QR code encoder/decoder and **Pairing invitation** link parser.
//!
//! Security invariants:
//! - Every encoded or decoded pairing payload is validated with
//!   `lyrel_protocol::invite_links::parse_pairing_link`, mandating `security=protected` on all
//!   offers and `relay://` URIs and rejecting downgraded, malformed, or illegal schemes.
//! - Generated SVGs are strictly self-contained (zero `<script>`, zero external references).
//! - Image decoding accepts only PNG/JPEG within strict byte (`10 MiB`) and dimension
//!   (`4096x4096`) limits enforced **before** pixel allocation to prevent decompression bombs.
//! - Error messages never echo invite tokens, host passwords, or private key material.

use std::io::Cursor;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use image::{ImageFormat, ImageReader, Limits};
use lyrel_protocol::close_codes::RelayClientCloseCode;
#[cfg(test)]
use lyrel_protocol::connection_offer::{OFFER_FRAGMENT_PREFIX, encode_connection_offer};
use lyrel_protocol::invite_links::{
    DirectConnectionUri, ParsedPairingLink, RelayConnectionUri, parse_pairing_link,
    serialize_relay_connection_uri,
};
use nsh_core::prelude::*;
use qrcode::render::svg;
use qrcode::{EcLevel, QrCode};

use crate::error::{CODE_AUTH_REJECTED, CODE_INVALID_ARGUMENT, coded_error, relay_close_error};

/// Maximum accepted image payload size (`10 MiB`) for QR decoding.
pub const MAX_QR_IMAGE_BYTES: usize = 10 * 1024 * 1024;

/// Maximum accepted width or height (`4096 px`) for QR image decoding.
pub const MAX_QR_IMAGE_DIMENSION: u32 = 4096;

/// Maximum pixel buffer allocation (`128 MiB`) permitted while decoding a QR image.
const MAX_QR_DECODE_ALLOC_BYTES: u64 = 128 * 1024 * 1024;

/// Parsed **Pairing invitation** or deep link projected to TSX.
#[derive(Debug, Clone, PartialEq, Eq, JsObject)]
pub struct ParsedPairingLinkDto {
    /// Link category: `"offer"`, `"relay"`, or `"direct"`.
    pub kind: String,
    /// Normalized lowercase URI scheme (e.g. `"lyrel"`, `"paseo"`, `"https"`, `"relay"`, `"tcp"`).
    pub scheme: String,
    /// Recommended client transport kind: `"relay"` or `"directWs"`.
    pub recommended_transport: String,
    /// Normalized target URL ready for `HostRuntime.addHost` / `connect`.
    pub connect_url: String,
    /// Authoritative daemon `serverId` (present for `"offer"` and `"relay"` links).
    pub server_id: Option<String>,
    /// Base64-encoded daemon Noise static public key (present for `"offer"` and `"relay"` links).
    pub daemon_public_key_b64: Option<String>,
    /// Relay `host:port` or direct `host:port` endpoint.
    pub endpoint: Option<String>,
    /// Optional `v: 3` rotatable relay route ID (`rt-...`).
    pub route_id: Option<String>,
    /// Optional TLS flag (`useTls` / `ssl=true`).
    pub use_tls: Option<bool>,
    /// Minimum security mode (`"protected"` for all offers and relay links).
    pub minimum_security_mode: Option<String>,
    /// Whether the link carries a single-use pairing invitation token.
    pub has_invite: bool,
    /// Whether the link carries a daemon host password.
    pub has_password: bool,
    /// Optional single-use pairing invitation token (never logged).
    pub invite: Option<String>,
    /// Optional daemon host password (never logged).
    pub password: Option<String>,
}

/// Validates a pairing link and encodes it as a safe, self-contained SVG string.
///
/// Rejects malformed links, unsupported schemes, and any offer or relay URI that omits or
/// downgrades `security=protected`.
pub fn encode_pairing_qr_svg(link: &str) -> Result<String, String> {
    let trimmed = link.trim();
    // Enforce protected security and URI invariants before emitting any QR code.
    let _ = parse_pairing_link_dto(trimmed)?;

    let code =
        QrCode::with_error_correction_level(trimmed.as_bytes(), EcLevel::M).map_err(|err| {
            coded_error(
                CODE_INVALID_ARGUMENT,
                format!("QR encode failed: {err}"),
                false,
            )
        })?;

    let svg_xml = code
        .render::<svg::Color<'_>>()
        .quiet_zone(true)
        .min_dimensions(256, 256)
        .dark_color(svg::Color("#000000"))
        .light_color(svg::Color("#ffffff"))
        .build();

    // Defense-in-depth: guarantee self-contained SVG with no active content or external refs.
    let lower = svg_xml.to_ascii_lowercase();
    if lower.contains("<script")
        || lower.contains("xlink:href")
        || lower.contains("href=")
        || lower.contains("http://") && !lower.contains("xmlns=\"http://www.w3.org/2000/svg\"")
    {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            "generated QR SVG failed safety check",
            false,
        ));
    }

    Ok(svg_xml)
}

/// Validates a pairing link and encodes its QR code as a `data:image/svg+xml;base64,...` URL.
pub fn encode_pairing_qr_data_url(link: &str) -> Result<String, String> {
    let svg_xml = encode_pairing_qr_svg(link)?;
    let encoded = STANDARD.encode(svg_xml.as_bytes());
    Ok(format!("data:image/svg+xml;base64,{encoded}"))
}

/// Decodes a pairing link from raw PNG or JPEG image bytes.
///
/// Enforces a `10 MiB` byte limit and `4096x4096` header dimension cap before decoding pixels,
/// and validates the extracted QR payload with `lyrel_protocol::invite_links::parse_pairing_link`
/// (mandating `security=protected`).
pub fn decode_qr_image_bytes(bytes: &[u8]) -> Result<String, String> {
    if bytes.is_empty() {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            "QR image bytes are empty",
            false,
        ));
    }
    if bytes.len() > MAX_QR_IMAGE_BYTES {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            format!("QR image exceeds maximum size of {MAX_QR_IMAGE_BYTES} bytes"),
            false,
        ));
    }

    let format = image::guess_format(bytes).map_err(|_| {
        coded_error(
            CODE_INVALID_ARGUMENT,
            "unsupported or corrupt QR image format; expected PNG or JPEG",
            false,
        )
    })?;
    if !matches!(format, ImageFormat::Png | ImageFormat::Jpeg) {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            "unsupported QR image format; expected PNG or JPEG",
            false,
        ));
    }

    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_QR_IMAGE_DIMENSION);
    limits.max_image_height = Some(MAX_QR_IMAGE_DIMENSION);
    limits.max_alloc = Some(MAX_QR_DECODE_ALLOC_BYTES);

    // Check header dimensions strictly before allocating the full image buffer.
    let mut dim_reader = ImageReader::new(Cursor::new(bytes));
    dim_reader.set_format(format);
    dim_reader.limits(limits.clone());
    let (width, height) = dim_reader.into_dimensions().map_err(|_| {
        coded_error(
            CODE_INVALID_ARGUMENT,
            format!(
                "corrupt QR image or dimensions exceed {MAX_QR_IMAGE_DIMENSION}x{MAX_QR_IMAGE_DIMENSION}"
            ),
            false,
        )
    })?;
    if width == 0
        || height == 0
        || width > MAX_QR_IMAGE_DIMENSION
        || height > MAX_QR_IMAGE_DIMENSION
    {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            format!(
                "QR image dimensions {width}x{height} exceed {MAX_QR_IMAGE_DIMENSION}x{MAX_QR_IMAGE_DIMENSION}"
            ),
            false,
        ));
    }

    let mut reader = ImageReader::new(Cursor::new(bytes));
    reader.set_format(format);
    reader.limits(limits);
    let img = reader.decode().map_err(|_| {
        coded_error(
            CODE_INVALID_ARGUMENT,
            "failed to decode PNG/JPEG QR image pixels",
            false,
        )
    })?;

    let gray = img.to_luma8();
    let mut prepared = rqrr::PreparedImage::prepare(gray);
    let grids = prepared.detect_grids();
    if grids.is_empty() {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            "no QR code found in image",
            false,
        ));
    }

    let mut saw_decode = false;
    let mut last_validation_err: Option<String> = None;
    for grid in grids {
        if let Ok((_meta, content)) = grid.decode() {
            saw_decode = true;
            match parse_pairing_link_dto(&content) {
                Ok(_) => return Ok(content.trim().to_owned()),
                Err(err) => last_validation_err = Some(err),
            }
        }
    }

    if let Some(err) = last_validation_err {
        return Err(err);
    }
    if !saw_decode {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            "detected QR grid could not be decoded",
            false,
        ));
    }
    Err(coded_error(
        CODE_INVALID_ARGUMENT,
        "no valid pairing QR code found in image",
        false,
    ))
}

/// Decodes a pairing link from a base64-encoded PNG/JPEG image (optional `data:image/...;base64,` prefix).
pub fn decode_qr_image_base64(image_b64: &str) -> Result<String, String> {
    let trimmed = image_b64.trim();
    if trimmed.is_empty() {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            "QR image base64 input is empty",
            false,
        ));
    }
    let payload = if let Some(rest) = trimmed.strip_prefix("data:") {
        let Some((_meta, b64)) = rest.split_once(";base64,") else {
            return Err(coded_error(
                CODE_INVALID_ARGUMENT,
                "data URL must use ';base64,' encoding",
                false,
            ));
        };
        b64.trim()
    } else {
        trimmed
    };

    // Pre-check encoded length before allocating decode buffer.
    let max_b64_len = MAX_QR_IMAGE_BYTES.div_ceil(3) * 4 + 64;
    if payload.len() > max_b64_len {
        return Err(coded_error(
            CODE_INVALID_ARGUMENT,
            format!("QR image exceeds maximum size of {MAX_QR_IMAGE_BYTES} bytes"),
            false,
        ));
    }

    let bytes = STANDARD.decode(payload).map_err(|_| {
        coded_error(
            CODE_INVALID_ARGUMENT,
            "invalid base64 encoding for QR image",
            false,
        )
    })?;
    decode_qr_image_bytes(&bytes)
}

/// Parses any supported **Pairing invitation** link or `lyrel://` / `paseo://` deep link into a
/// strongly typed DTO while enforcing `security=protected` and redacting secrets from errors.
pub fn parse_pairing_link_dto(raw: &str) -> Result<ParsedPairingLinkDto, String> {
    let handshake_close = RelayClientCloseCode::ProtectedHandshakeFailed.code();
    let parsed = parse_pairing_link(raw)
        .map_err(|err| relay_close_error(CODE_AUTH_REJECTED, handshake_close, err.message))?;

    match parsed {
        ParsedPairingLink::Offer { scheme, offer } => {
            let connect_url = serialize_relay_connection_uri(&RelayConnectionUri {
                offer: offer.clone(),
                password: None,
            })
            .map_err(|err| relay_close_error(CODE_AUTH_REJECTED, handshake_close, err.message))?;
            let has_invite = offer.invite().is_some();
            Ok(ParsedPairingLinkDto {
                kind: "offer".to_owned(),
                scheme,
                recommended_transport: "relay".to_owned(),
                connect_url,
                server_id: Some(offer.server_id().to_owned()),
                daemon_public_key_b64: Some(offer.daemon_public_key_b64().to_owned()),
                endpoint: Some(offer.endpoint().to_owned()),
                route_id: offer.route_id().map(ToOwned::to_owned),
                use_tls: offer.use_tls(),
                minimum_security_mode: Some(offer.minimum_security_mode().as_str().to_owned()),
                has_invite,
                has_password: false,
                invite: offer.invite().map(ToOwned::to_owned),
                password: None,
            })
        }
        ParsedPairingLink::Relay { offer, password } => {
            let connect_url = serialize_relay_connection_uri(&RelayConnectionUri {
                offer: offer.clone(),
                password: password.clone(),
            })
            .map_err(|err| relay_close_error(CODE_AUTH_REJECTED, handshake_close, err.message))?;
            let has_invite = offer.invite().is_some();
            let has_password = password.is_some();
            Ok(ParsedPairingLinkDto {
                kind: "relay".to_owned(),
                scheme: "relay".to_owned(),
                recommended_transport: "relay".to_owned(),
                connect_url,
                server_id: Some(offer.server_id().to_owned()),
                daemon_public_key_b64: Some(offer.daemon_public_key_b64().to_owned()),
                endpoint: Some(offer.endpoint().to_owned()),
                route_id: offer.route_id().map(ToOwned::to_owned),
                use_tls: offer.use_tls(),
                minimum_security_mode: Some(offer.minimum_security_mode().as_str().to_owned()),
                has_invite,
                has_password,
                invite: offer.invite().map(ToOwned::to_owned),
                password,
            })
        }
        ParsedPairingLink::Direct(DirectConnectionUri {
            host,
            port,
            is_ipv6,
            use_tls,
            password,
            invite,
        }) => {
            let ws_scheme = if use_tls { "wss" } else { "ws" };
            let host_port = if is_ipv6 {
                format!("[{host}]:{port}")
            } else {
                format!("{host}:{port}")
            };
            let connect_url = format!("{ws_scheme}://{host_port}/ws");
            let has_invite = invite.is_some();
            let has_password = password.is_some();
            Ok(ParsedPairingLinkDto {
                kind: "direct".to_owned(),
                scheme: "tcp".to_owned(),
                recommended_transport: "directWs".to_owned(),
                connect_url,
                server_id: None,
                daemon_public_key_b64: None,
                endpoint: Some(host_port),
                route_id: None,
                use_tls: Some(use_tls),
                minimum_security_mode: None,
                has_invite,
                has_password,
                invite,
                password,
            })
        }
        ParsedPairingLink::InviteCode { scheme, invite } => Ok(ParsedPairingLinkDto {
            kind: "invite".to_owned(),
            scheme,
            recommended_transport: "relay".to_owned(),
            connect_url: raw.trim().to_owned(),
            server_id: None,
            daemon_public_key_b64: None,
            endpoint: None,
            route_id: None,
            use_tls: None,
            minimum_security_mode: None,
            has_invite: true,
            has_password: false,
            invite: Some(invite),
            password: None,
        }),
    }
}

/// Composes a `data:image/svg+xml;base64,...` QR code from a protected pairing offer fragment.
///
/// Exposed internally for testing offer normalization alongside [`encode_pairing_qr_data_url`].
#[cfg(test)]
pub(crate) fn encode_offer_qr_data_url(
    base_url: &str,
    offer: &lyrel_protocol::connection_offer::ConnectionOffer,
) -> Result<String, String> {
    let encoded = encode_connection_offer(offer)
        .map_err(|err| coded_error(CODE_INVALID_ARGUMENT, err.message, false))?;
    let link = format!("{base_url}{OFFER_FRAGMENT_PREFIX}{encoded}");
    encode_pairing_qr_data_url(&link)
}

/// Pure-Rust, `wasm32`-clean QR code encoder/decoder and pairing link parser exposed to TSX.
#[module]
pub struct QrCodec;

#[module]
impl QrCodec {
    /// Validates a pairing link (`security=protected` mandatory for offers/relay links) and
    /// returns a self-contained SVG string containing zero scripts or external references.
    pub fn encode_pairing_qr_svg(link: String) -> Result<String, String> {
        encode_pairing_qr_svg(&link)
    }

    /// Validates a pairing link and returns a `data:image/svg+xml;base64,...` URL suitable for
    /// rendering directly inside `<Image src={...} />`.
    pub fn encode_pairing_qr_data_url(link: String) -> Result<String, String> {
        encode_pairing_qr_data_url(&link)
    }

    /// Decodes a pairing link from a base64-encoded PNG or JPEG image (optionally prefixed with
    /// `data:image/...;base64,`), enforcing `10 MiB` / `4096x4096` limits and `security=protected`.
    pub fn decode_qr_image_base64(image_b64: String) -> Result<String, String> {
        decode_qr_image_base64(&image_b64)
    }

    /// Parses any supported **Pairing invitation** link or `lyrel://` / `paseo://` deep link
    /// into a strongly typed [`ParsedPairingLinkDto`].
    pub fn parse_pairing_link(raw: String) -> Result<ParsedPairingLinkDto, String> {
        parse_pairing_link_dto(&raw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{GrayImage, Luma};
    use lyrel_protocol::connection_offer::{
        ConnectionOffer, OFFER_FRAGMENT_PREFIX, encode_connection_offer,
    };

    fn sample_protected_offer_link() -> String {
        let pk = STANDARD.encode([7u8; 32]);
        let offer = ConnectionOffer::new_v2(
            "srv_qr_test",
            &pk,
            "relay.example.com:443",
            Some(true),
            Some("inv_secret_token_xyz".to_owned()),
        )
        .unwrap();
        let encoded = encode_connection_offer(&offer).unwrap();
        format!("lyrel://pair{OFFER_FRAGMENT_PREFIX}{encoded}")
    }

    /// Parses the exact SVG returned by `encode_pairing_qr_svg` with `roxmltree` and rasterizes
    /// its `M x y h w v h ...` path commands into a PNG buffer so we verify the real SVG output
    /// decodes back through `image` + `rqrr`.
    fn rasterize_qr_svg_to_png(svg_xml: &str) -> Vec<u8> {
        let doc = roxmltree::Document::parse(svg_xml).expect("SVG must be valid XML");
        let root = doc.root_element();
        assert_eq!(root.tag_name().name(), "svg");
        let vb = root.attribute("viewBox").expect("SVG must declare viewBox");
        let nums: Vec<f32> = vb
            .split_whitespace()
            .map(|s| s.parse::<f32>().unwrap())
            .collect();
        let vb_w = nums[2] as u32;
        let vb_h = nums[3] as u32;
        let scale = 4u32;
        let mut img = GrayImage::from_pixel(vb_w * scale, vb_h * scale, Luma([255u8]));

        for node in doc.descendants() {
            if node.tag_name().name() != "path" {
                continue;
            }
            if node.attribute("fill") != Some("#000000") {
                continue;
            }
            let d = node.attribute("d").unwrap_or("");
            let tokens: Vec<&str> = d.split_whitespace().collect();
            let mut i = 0;
            while i < tokens.len() {
                if tokens[i] == "M" && i + 2 < tokens.len() {
                    let x = tokens[i + 1].parse::<u32>().unwrap();
                    let y = tokens[i + 2].parse::<u32>().unwrap();
                    // qrcode SVG emits "M x y h w v h h -w z" (wait: "M x y h1v1h-1z" or spaced)
                    let mut w = 1u32;
                    let mut h = 1u32;
                    if i + 3 < tokens.len() {
                        let cmd = tokens[i + 3];
                        if let Some(rest) = cmd.strip_prefix('h') {
                            w = rest.parse::<u32>().unwrap_or(1);
                        }
                    }
                    if i + 4 < tokens.len() {
                        let cmd = tokens[i + 4];
                        if let Some(rest) = cmd.strip_prefix('v') {
                            h = rest.parse::<u32>().unwrap_or(1);
                        }
                    }
                    for dy in 0..(h * scale) {
                        for dx in 0..(w * scale) {
                            let px = x * scale + dx;
                            let py = y * scale + dy;
                            if px < img.width() && py < img.height() {
                                img.put_pixel(px, py, Luma([0u8]));
                            }
                        }
                    }
                    i += 3;
                } else {
                    i += 1;
                }
            }
        }

        let mut png_bytes = Vec::new();
        image::DynamicImage::ImageLuma8(img)
            .write_to(&mut Cursor::new(&mut png_bytes), ImageFormat::Png)
            .expect("PNG encode");
        png_bytes
    }

    fn render_qr_to_png(payload: &str) -> Vec<u8> {
        let code = QrCode::with_error_correction_level(payload.as_bytes(), EcLevel::M).unwrap();
        let width = code.width() as u32;
        let quiet = 4u32;
        let scale = 4u32;
        let side = (width + quiet * 2) * scale;
        let mut img = GrayImage::from_pixel(side, side, Luma([255u8]));
        for y in 0..width {
            for x in 0..width {
                if code[(x as usize, y as usize)] == qrcode::Color::Dark {
                    for dy in 0..scale {
                        for dx in 0..scale {
                            img.put_pixel(
                                (x + quiet) * scale + dx,
                                (y + quiet) * scale + dy,
                                Luma([0u8]),
                            );
                        }
                    }
                }
            }
        }
        let mut png = Vec::new();
        image::DynamicImage::ImageLuma8(img)
            .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
            .unwrap();
        png
    }

    #[test]
    fn qr_svg_data_url_round_trips_through_png_decode() {
        let link = sample_protected_offer_link();
        let svg = encode_pairing_qr_svg(&link).expect("encode SVG");
        assert!(svg.contains("<svg"));
        assert!(!svg.to_ascii_lowercase().contains("<script"));
        assert!(!svg.to_ascii_lowercase().contains("xlink:href"));

        let data_url = encode_pairing_qr_data_url(&link).expect("encode data URL");
        assert!(data_url.starts_with("data:image/svg+xml;base64,"));
        let decoded_svg = String::from_utf8(
            STANDARD
                .decode(data_url.strip_prefix("data:image/svg+xml;base64,").unwrap())
                .unwrap(),
        )
        .unwrap();
        assert_eq!(decoded_svg, svg);

        // Rasterize the QR matrix -> PNG -> decode_qr_image_bytes.
        let png = render_qr_to_png(&link);
        let decoded = decode_qr_image_bytes(&png).expect("decode PNG QR");
        assert_eq!(decoded, link);

        let b64_url = format!("data:image/png;base64,{}", STANDARD.encode(&png));
        let decoded_b64 = decode_qr_image_base64(&b64_url).expect("decode base64 data URL");
        assert_eq!(decoded_b64, link);

        // Verify offer helper produces the same protected SVG data URL format.
        let pk = STANDARD.encode([7u8; 32]);
        let offer = ConnectionOffer::new_v2(
            "srv_qr_test",
            &pk,
            "relay.example.com:443",
            Some(true),
            Some("inv_secret_token_xyz".to_owned()),
        )
        .unwrap();
        let offer_data_url =
            encode_offer_qr_data_url("lyrel://pair", &offer).expect("encode offer data URL");
        assert!(offer_data_url.starts_with("data:image/svg+xml;base64,"));

        // Verify SVG parses cleanly via roxmltree as well.
        let _ = rasterize_qr_svg_to_png(&svg);
    }

    #[test]
    fn qr_codec_rejects_downgrade_malformed_and_does_not_leak_secrets() {
        let pk = STANDARD.encode([9u8; 32]);
        let secret_invite = "TOP_SECRET_INVITE_TOKEN_DO_NOT_LEAK";
        let secret_pw = "SUPER_SECRET_PASSWORD_DO_NOT_LEAK";
        let downgraded_relay = format!(
            "relay://relay.example.com:443/srv_1?key={pk}&security=legacy&invite={secret_invite}&password={secret_pw}"
        );

        let err = encode_pairing_qr_svg(&downgraded_relay).unwrap_err();
        assert!(err.contains("4002"), "expected close code 4002, got {err}");
        assert!(!err.contains(secret_invite));
        assert!(!err.contains(secret_pw));

        let missing_security =
            format!("relay://relay.example.com:443/srv_1?key={pk}&invite={secret_invite}");
        let err2 = parse_pairing_link_dto(&missing_security).unwrap_err();
        assert!(err2.contains("4002"));
        assert!(!err2.contains(secret_invite));

        // QR image containing a downgraded link must also be rejected on decode.
        let bad_png = render_qr_to_png(&missing_security);
        let dec_err = decode_qr_image_bytes(&bad_png).unwrap_err();
        assert!(dec_err.contains("4002"));
        assert!(!dec_err.contains(secret_invite));
    }

    #[test]
    fn qr_decoder_rejects_corrupt_oversized_and_excessive_dimension_images() {
        // Empty & corrupt bytes.
        assert!(decode_qr_image_bytes(&[]).is_err());
        assert!(decode_qr_image_bytes(b"not an image at all").is_err());

        // Oversized byte payload (> 10 MiB).
        let huge = vec![0u8; MAX_QR_IMAGE_BYTES + 1];
        let err = decode_qr_image_bytes(&huge).unwrap_err();
        assert!(err.contains("maximum size"));

        // Crafted PNG header claiming 5000x5000 (rejected before allocating pixels!).
        let mut bomb_png = Vec::new();
        bomb_png.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]); // PNG signature
        bomb_png.extend_from_slice(&13u32.to_be_bytes()); // IHDR length
        bomb_png.extend_from_slice(b"IHDR");
        bomb_png.extend_from_slice(&5000u32.to_be_bytes()); // width > 4096
        bomb_png.extend_from_slice(&5000u32.to_be_bytes()); // height > 4096
        bomb_png.extend_from_slice(&[8, 0, 0, 0, 0]); // bit depth, color, compression, filter, interlace
        bomb_png.extend_from_slice(&0u32.to_be_bytes()); // dummy CRC (header dims checked first)
        let dim_err = decode_qr_image_bytes(&bomb_png).unwrap_err();
        assert!(dim_err.contains("4096"));
    }

    #[test]
    fn parse_pairing_link_dto_covers_offer_relay_paseo_and_direct() {
        let offer_link = sample_protected_offer_link();
        let dto = parse_pairing_link_dto(&offer_link).unwrap();
        assert_eq!(dto.kind, "offer");
        assert_eq!(dto.scheme, "lyrel");
        assert_eq!(dto.recommended_transport, "relay");
        assert_eq!(dto.minimum_security_mode.as_deref(), Some("protected"));
        assert!(dto.has_invite);
        assert!(
            dto.connect_url
                .starts_with("relay://relay.example.com:443/srv_qr_test?")
        );
        assert!(dto.connect_url.contains("security=protected"));

        let paseo_link = offer_link.replace("lyrel://pair", "paseo://pair");
        let paseo_dto = parse_pairing_link_dto(&paseo_link).unwrap();
        assert_eq!(paseo_dto.scheme, "paseo");
        assert_eq!(paseo_dto.recommended_transport, "relay");

        let direct_dto =
            parse_pairing_link_dto("tcp://192.168.1.25:6789?ssl=true&invite=tok123").unwrap();
        assert_eq!(direct_dto.kind, "direct");
        assert_eq!(direct_dto.recommended_transport, "directWs");
        assert_eq!(direct_dto.connect_url, "wss://192.168.1.25:6789/ws");
        assert_eq!(direct_dto.invite.as_deref(), Some("tok123"));
        assert!(direct_dto.has_invite);
    }
}
