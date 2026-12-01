//! Native OpenSSL 3 TLS 1.3 External PSK client & mock server.
//!
//! Enforces every Beni SDK security requirement:
//! - TLS 1.3 only (`TLS_AES_128_GCM_SHA256`, ECDHE enabled)
//! - External PSK identity `Beni-SDK-v1` via RFC 8446 `SSL_CTX_set_psk_use_session_callback`
//! - Post-handshake assertions: `session_reused == true`, `peer_certificate == None`,
//!   `current_cipher == "TLS_AES_128_GCM_SHA256"`.

use crate::credentials::BENI_PSK_IDENTITY;
use anyhow::{anyhow, bail, Context, Result};
use foreign_types_shared::{ForeignType, ForeignTypeRef};
use openssl::ssl::{Ssl, SslConnector, SslContext, SslMethod, SslVerifyMode, SslVersion};
use openssl_sys::{self as ffi, SSL, SSL_CIPHER, SSL_CTX, SSL_SESSION};
use std::ffi::{c_char, c_int, c_uchar, c_void, CStr, CString};
use std::net::SocketAddr;
use std::pin::Pin;
use std::ptr;
use std::sync::OnceLock;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_openssl::SslStream;

// Standard OpenSSL 3 TLS 1.3 External PSK C API (RFC 8446) not all wrapped in openssl-sys.
unsafe extern "C" {
    fn SSL_SESSION_new() -> *mut SSL_SESSION;
    fn SSL_CIPHER_find(ssl: *mut SSL, ptr: *const c_uchar) -> *const SSL_CIPHER;
    fn SSL_SESSION_set1_master_key(sess: *mut SSL_SESSION, key: *const c_uchar, len: usize) -> c_int;
    fn SSL_SESSION_set_cipher(sess: *mut SSL_SESSION, cipher: *const SSL_CIPHER) -> c_int;
    fn SSL_SESSION_set_protocol_version(sess: *mut SSL_SESSION, version: c_int) -> c_int;
    fn SSL_CTX_set_psk_use_session_callback(
        ctx: *mut SSL_CTX,
        cb: Option<
            unsafe extern "C" fn(
                *mut SSL,
                *const ffi::EVP_MD,
                *mut *const c_uchar,
                *mut usize,
                *mut *mut SSL_SESSION,
            ) -> c_int,
        >,
    );
    fn SSL_CTX_set_psk_find_session_callback(
        ctx: *mut SSL_CTX,
        cb: Option<
            unsafe extern "C" fn(
                *mut SSL,
                *const c_uchar,
                usize,
                *mut *mut SSL_SESSION,
            ) -> c_int,
        >,
    );
}

const TLS13_CIPHER_NAME: &str = "TLS_AES_128_GCM_SHA256";

struct PskMaterial {
    identity: Vec<u8>,
    psk: [u8; 32],
}

fn psk_ex_data_index() -> c_int {
    static IDX: OnceLock<c_int> = OnceLock::new();
    *IDX.get_or_init(|| unsafe {
        ffi::CRYPTO_get_ex_new_index(
            ffi::CRYPTO_EX_INDEX_SSL_CTX,
            0,
            ptr::null_mut(),
            None,
            None,
            Some(free_psk_material),
        )
    })
}

unsafe extern "C" fn free_psk_material(
    _parent: *mut c_void,
    ptr: *mut c_void,
    _ad: *mut ffi::CRYPTO_EX_DATA,
    _idx: c_int,
    _argl: std::ffi::c_long,
    _argp: *mut c_void,
) {
    if !ptr.is_null() {
        unsafe {
            drop(Box::from_raw(ptr as *mut PskMaterial));
        }
    }
}

unsafe fn find_tls13_aes128_cipher(ssl: *mut SSL) -> *const SSL_CIPHER {
    // OpenSSL TLS 1.3 cipher TLS_AES_128_GCM_SHA256 has wire ID 0x1301 (bytes 0x13, 0x01)
    let id_bytes: [c_uchar; 2] = [0x13, 0x01];
    unsafe { SSL_CIPHER_find(ssl, id_bytes.as_ptr()) }
}

unsafe fn build_external_psk_session(ssl: *mut SSL, psk: &[u8; 32]) -> *mut SSL_SESSION {
    unsafe {
        let sess = SSL_SESSION_new();
        if sess.is_null() {
            return ptr::null_mut();
        }
        let cipher = find_tls13_aes128_cipher(ssl);
        if cipher.is_null()
            || SSL_SESSION_set1_master_key(sess, psk.as_ptr(), psk.len()) != 1
            || SSL_SESSION_set_cipher(sess, cipher) != 1
            || SSL_SESSION_set_protocol_version(sess, ffi::TLS1_3_VERSION) != 1
        {
            ffi::SSL_SESSION_free(sess);
            return ptr::null_mut();
        }
        sess
    }
}

unsafe extern "C" fn client_psk_use_session_cb(
    ssl: *mut SSL,
    _md: *const ffi::EVP_MD,
    id: *mut *const c_uchar,
    idlen: *mut usize,
    sess: *mut *mut SSL_SESSION,
) -> c_int {
    unsafe {
        let ctx = ffi::SSL_get_SSL_CTX(ssl);
        let raw = ffi::SSL_CTX_get_ex_data(ctx, psk_ex_data_index()) as *const PskMaterial;
        if raw.is_null() {
            return 0;
        }
        let mat = &*raw;
        let s = build_external_psk_session(ssl, &mat.psk);
        if s.is_null() {
            return 0;
        }
        *id = mat.identity.as_ptr();
        *idlen = mat.identity.len();
        *sess = s;
        1
    }
}

unsafe extern "C" fn server_psk_find_session_cb(
    ssl: *mut SSL,
    identity: *const c_uchar,
    identity_len: usize,
    sess: *mut *mut SSL_SESSION,
) -> c_int {
    unsafe {
        let ctx = ffi::SSL_get_SSL_CTX(ssl);
        let raw = ffi::SSL_CTX_get_ex_data(ctx, psk_ex_data_index()) as *const PskMaterial;
        if raw.is_null() || identity.is_null() {
            *sess = ptr::null_mut();
            return 1;
        }
        let mat = &*raw;
        let offered = std::slice::from_raw_parts(identity, identity_len);
        if offered != mat.identity.as_slice() {
            *sess = ptr::null_mut();
            return 1;
        }
        let s = build_external_psk_session(ssl, &mat.psk);
        if s.is_null() {
            return 0;
        }
        *sess = s;
        1
    }
}

fn attach_psk_to_ctx(ctx_ptr: *mut ffi::SSL_CTX, identity: &str, psk: [u8; 32]) -> Result<()> {
    let mat = Box::new(PskMaterial {
        identity: identity.as_bytes().to_vec(),
        psk,
    });
    let raw = Box::into_raw(mat) as *mut c_void;
    let ok = unsafe { ffi::SSL_CTX_set_ex_data(ctx_ptr, psk_ex_data_index(), raw) };
    if ok != 1 {
        unsafe { drop(Box::from_raw(raw as *mut PskMaterial)) };
        bail!("SSL_CTX_set_ex_data failed");
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct TlsHandshakeReport {
    pub cipher: String,
    pub version: String,
    pub session_reused: bool,
    pub peer_cert_absent: bool,
    pub elapsed_ms: u64,
}

/// Dial Beni robot TCP 1024 using TLS 1.3 External PSK (`TLS_AES_128_GCM_SHA256`, `Beni-SDK-v1`).
pub async fn dial_psk_tls(
    addr: SocketAddr,
    psk: [u8; 32],
    timeout: Duration,
) -> Result<(SslStream<TcpStream>, TlsHandshakeReport)> {
    let t0 = std::time::Instant::now();
    let mut builder = SslConnector::builder(SslMethod::tls_client())?;
    builder.set_min_proto_version(Some(SslVersion::TLS1_3))?;
    builder.set_max_proto_version(Some(SslVersion::TLS1_3))?;
    builder.set_ciphersuites(TLS13_CIPHER_NAME)?;
    builder.set_verify(SslVerifyMode::NONE);
    let connector = builder.build();
    let ctx_ptr = connector.context().as_ptr();

    attach_psk_to_ctx(ctx_ptr, BENI_PSK_IDENTITY, psk)?;
    unsafe {
        SSL_CTX_set_psk_use_session_callback(ctx_ptr, Some(client_psk_use_session_cb));
    }

    let tcp = tokio::time::timeout(timeout, TcpStream::connect(addr))
        .await
        .with_context(|| format!("TCP connect to {addr} timed out"))?
        .with_context(|| format!("TCP connect to {addr} failed"))?;
    let _ = tcp.set_nodelay(true);

    let ssl = Ssl::new(connector.context())?;
    let mut stream = SslStream::new(ssl, tcp)?;
    tokio::time::timeout(timeout, Pin::new(&mut stream).connect())
        .await
        .context("TLS 1.3 PSK handshake timed out (robot limit is 3s)")?
        .context("TLS 1.3 PSK handshake failed")?;

    let ssl_ref = stream.ssl();
    let cipher = ssl_ref
        .current_cipher()
        .map(|c| c.name().to_string())
        .unwrap_or_default();
    let version = ssl_ref.version_str().to_string();
    let session_reused = ssl_ref.session_reused();
    let peer_cert_absent = ssl_ref.peer_certificate().is_none();

    if !session_reused {
        bail!("TLS handshake did NOT use external PSK (session_reused=false)");
    }
    if !peer_cert_absent {
        bail!("TLS handshake unexpectedly presented a peer certificate instead of external PSK");
    }
    if cipher != TLS13_CIPHER_NAME {
        bail!("TLS cipher mismatch: expected {TLS13_CIPHER_NAME}, got {cipher}");
    }

    Ok((
        stream,
        TlsHandshakeReport {
            cipher,
            version,
            session_reused,
            peer_cert_absent,
            elapsed_ms: t0.elapsed().as_millis() as u64,
        },
    ))
}

/// Build an OpenSSL TLS 1.3 External PSK server context for M2 wire-level Mock Beni robot testing.
pub fn build_mock_psk_tls_server_ctx(psk: [u8; 32]) -> Result<SslContext> {
    let mut builder = SslContext::builder(SslMethod::tls_server())?;
    builder.set_min_proto_version(Some(SslVersion::TLS1_3))?;
    builder.set_max_proto_version(Some(SslVersion::TLS1_3))?;
    builder.set_ciphersuites(TLS13_CIPHER_NAME)?;
    let ctx = builder.build();
    let ctx_ptr = ctx.as_ptr();
    attach_psk_to_ctx(ctx_ptr, BENI_PSK_IDENTITY, psk)?;
    unsafe {
        SSL_CTX_set_psk_find_session_callback(ctx_ptr, Some(server_psk_find_session_cb));
    }
    Ok(ctx)
}

pub async fn accept_psk_tls(ctx: &SslContext, tcp: TcpStream) -> Result<SslStream<TcpStream>> {
    let _ = tcp.set_nodelay(true);
    let ssl = Ssl::new(ctx)?;
    let mut stream = SslStream::new(ssl, tcp)?;
    Pin::new(&mut stream)
        .accept()
        .await
        .map_err(|e| anyhow!("Mock TLS 1.3 PSK accept failed: {e}"))?;
    Ok(stream)
}

#[allow(dead_code)]
fn _cstr_helper(s: &str) -> Result<CString> {
    Ok(CString::new(s)?)
}
#[allow(dead_code)]
unsafe fn _from_cstr(p: *const c_char) -> String {
    if p.is_null() {
        String::new()
    } else {
        unsafe { CStr::from_ptr(p).to_string_lossy().into_owned() }
    }
}
