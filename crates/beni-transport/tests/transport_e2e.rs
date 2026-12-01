use beni_protocol::BeniCodec;
use beni_transport::*;
use serde_json::json;
use std::net::SocketAddr;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use zenoh::bytes::Encoding;

#[test]
fn credentials_derives_consistent_psk_across_encodings() {
    let (creds, psk1) = BeniCredentials::generate_mock_pair("127.0.0.1", 1024);
    let mut creds_b64 = creds.clone();
    use base64::Engine;
    creds_b64.pair_id = base64::engine::general_purpose::STANDARD.encode(creds.pair_id_bytes().unwrap());
    creds_b64.private_key =
        base64::engine::general_purpose::STANDARD.encode(creds.client_private_key_bytes().unwrap());
    let psk2 = creds_b64.derive_external_psk().unwrap();
    assert_eq!(psk1, psk2);
}

#[tokio::test]
async fn psk_tls_1_3_handshake_succeeds_and_rejects_wrong_psk() {
    let (_creds, psk) = BeniCredentials::generate_mock_pair("127.0.0.1", 0);
    let srv_ctx = build_mock_psk_tls_server_ctx(psk).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let srv = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let mut s = accept_psk_tls(&srv_ctx, tcp).await.unwrap();
        let mut buf = [0u8; 4];
        s.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"ping");
        s.write_all(b"pong").await.unwrap();
        let _ = s.flush().await;
    });

    let (mut cli, report) = dial_psk_tls(addr, psk, Duration::from_secs(3)).await.unwrap();
    assert!(report.session_reused);
    assert!(report.peer_cert_absent);
    assert_eq!(report.cipher, "TLS_AES_128_GCM_SHA256");
    cli.write_all(b"ping").await.unwrap();
    let _ = cli.flush().await;
    let mut rsp = [0u8; 4];
    cli.read_exact(&mut rsp).await.unwrap();
    assert_eq!(&rsp, b"pong");
    srv.await.unwrap();

    // Wrong PSK must fail!
    let srv_ctx2 = build_mock_psk_tls_server_ctx(psk).unwrap();
    let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr2 = listener2.local_addr().unwrap();
    let _srv2 = tokio::spawn(async move {
        if let Ok((tcp, _)) = listener2.accept().await {
            let _ = accept_psk_tls(&srv_ctx2, tcp).await;
        }
    });
    let bad_psk = [0xFFu8; 32];
    assert!(dial_psk_tls(addr2, bad_psk, Duration::from_secs(2)).await.is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn full_m2_wire_e2e_tls_zenoh_webrtc_session_and_rpc() {
    // Spawn an in-test full wire-level mock Beni robot:
    // TCP PSK-TLS -> Signaling Zenoh -> str0m WebRTC -> Business Zenoh -> beni/session + ping_rsp!
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let tcp_port = listener.local_addr().unwrap().port();
    let (creds, psk) = BeniCredentials::generate_mock_pair("127.0.0.1", tcp_port);
    let srv_ctx = build_mock_psk_tls_server_ctx(psk).unwrap();

    let robot_task = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let tls = accept_psk_tls(&srv_ctx, tcp).await.unwrap();

        // Signaling Zenoh peer bridged to PSK-TLS stream
        let (sig_peer, sig_port) = open_mock_zenoh_peer().await.unwrap();
        let offer_sub = sig_peer.declare_subscriber("app/sdk/webrtc/offer").await.unwrap();
        let pipe_task = tokio::spawn(async move {
            let ztcp = TcpStream::connect(("127.0.0.1", sig_port)).await.unwrap();
            let _ = ztcp.set_nodelay(true);
            let (mut zr, mut zw) = tokio::io::split(ztcp);
            let (mut tr, mut tw) = tokio::io::split(tls);
            tokio::select! {
                _ = tokio::io::copy(&mut tr, &mut zw) => {},
                _ = tokio::io::copy(&mut zr, &mut tw) => {},
            }
        });

        let offer_sample = offer_sub.recv_async().await.unwrap();
        let offer_sdp = String::from_utf8(offer_sample.payload().to_bytes().to_vec()).unwrap();

        // Accept WebRTC offer
        let bind_udp: SocketAddr = "127.0.0.1:0".parse().unwrap();
        let (answer_sdp, _rtc_srv, dc_tx, mut dc_rx) =
            accept_mock_robot_offer(&offer_sdp, bind_udp).await.unwrap();

        sig_peer
            .put("device/sdk/webrtc/answer", answer_sdp.into_bytes())
            .encoding(Encoding::APPLICATION_OCTET_STREAM)
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(120)).await;
        drop(offer_sub);
        let _ = sig_peer.close().await;
        pipe_task.abort();

        // Business Zenoh peer bridged to WebRTC DataChannel `beni`
        let (biz_peer, biz_port) = open_mock_zenoh_peer().await.unwrap();
        let ping_sub = biz_peer.declare_subscriber("app/cmd/common/ping_req").await.unwrap();
        let ver_sub = biz_peer.declare_subscriber("app/cmd/common/get_version_req").await.unwrap();

        let _dc_bridge = tokio::spawn(async move {
            // Wait for first DC byte from client Zenoh before connecting to local biz_peer
            let first = match dc_rx.recv().await {
                Some(b) => b,
                None => return,
            };
            let ztcp = TcpStream::connect(("127.0.0.1", biz_port)).await.unwrap();
            let _ = ztcp.set_nodelay(true);
            let (mut zr, mut zw) = tokio::io::split(ztcp);
            let _ = zw.write_all(&first).await;
            let c2z = async move {
                while let Some(chunk) = dc_rx.recv().await {
                    if zw.write_all(&chunk).await.is_err() {
                        break;
                    }
                }
            };
            let z2c = async move {
                let mut buf = [0u8; 16384];
                loop {
                    match zr.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if dc_tx.send(buf[..n].to_vec()).await.is_err() {
                                break;
                            }
                        }
                    }
                }
            };
            tokio::select! { _ = c2z => {}, _ = z2c => {} }
        });

        // Push 17-byte `beni/session` every 100ms
        let sid_peer = biz_peer.clone();
        let mut sid17 = [0x5Au8; 17];
        sid17[16] = 0;
        let _sid_pub = tokio::spawn(async move {
            let mut iv = tokio::time::interval(Duration::from_millis(100));
            for _ in 0..40 {
                iv.tick().await;
                let _ = sid_peer.put("beni/session", sid17.to_vec()).await;
            }
        });

        let codec = BeniCodec::default();
        // Handle ping_req
        let ping_sample = ping_sub.recv_async().await.unwrap();
        assert_eq!(
            ping_sample.attachment().map(|a| a.to_bytes().to_vec()),
            Some(sid17[..16].to_vec()),
            "Client MUST attach 16-byte session_id!"
        );
        let ping_dec = codec
            .decode_envelope("app/cmd/common/ping_req", &ping_sample.payload().to_bytes())
            .unwrap();
        let ping_rsp = codec
            .encode_envelope(
                "device/cmd/common/ping_rsp",
                &json!({ "ret_code": 0, "ping_data": ping_dec.data["ping_data"] }),
                ping_dec.header_seq_num,
            )
            .unwrap();
        biz_peer
            .put("device/cmd/common/ping_rsp", ping_rsp)
            .encoding(Encoding::APPLICATION_PROTOBUF)
            .await
            .unwrap();

        // Handle get_version_req
        let ver_sample = ver_sub.recv_async().await.unwrap();
        let ver_dec = codec
            .decode_envelope("app/cmd/common/get_version_req", &ver_sample.payload().to_bytes())
            .unwrap();
        let ver_rsp = codec
            .encode_envelope(
                "device/cmd/common/get_version_rsp",
                &json!({
                    "ret_code": 0,
                    "major_version": 0x12,
                    "minor_version": 3,
                    "is_mass_product": 1
                }),
                ver_dec.header_seq_num,
            )
            .unwrap();
        biz_peer
            .put("device/cmd/common/get_version_rsp", ver_rsp)
            .encoding(Encoding::APPLICATION_PROTOBUF)
            .await
            .unwrap();

        tokio::time::sleep(Duration::from_millis(200)).await;
    });

    // Run real BeniClientSession against mock robot!
    let client = BeniClientSession::connect(&creds, ConnectOptions::default())
        .await
        .expect("Full M2 wire-level BeniClientSession connect failed");

    let ping_rsp = client
        .call_rpc(
            "/cmd/common/ping_req",
            &json!({ "ping_data": "hex:00112233445566778899aabbccddeeff" }),
            Some(Duration::from_secs(3)),
        )
        .await
        .unwrap();
    assert_eq!(ping_rsp.data["ret_code"], json!(0));
    assert_eq!(
        ping_rsp.data["ping_data"],
        json!("hex:00112233445566778899aabbccddeeff")
    );

    let ver_rsp = client
        .call_rpc("/cmd/common/get_version_req", &json!({}), Some(Duration::from_secs(3)))
        .await
        .unwrap();
    assert_eq!(ver_rsp.data["ret_code"], json!(0));
    assert_eq!(ver_rsp.data["major_version"], json!(0x12));
    assert_eq!(ver_rsp.data["is_mass_product"], json!(1));

    let tl = client.timeline.read().await.clone();
    assert_eq!(tl.stage, Some(ConnectionStage::Online));
    let offer = tl.offer_sdp.as_deref().unwrap();
    assert!(offer.contains("H265"));
    assert!(!offer.contains("a=msid-semantic:"), "offer must strip a=msid-semantic");
    assert!(!offer.contains("a=msid:"), "offer must strip a=msid");
    assert!(!offer.contains("a=ssrc:"), "offer must strip a=ssrc");
    assert!(!offer.contains("a=ssrc-group:"), "offer must strip a=ssrc-group");

    client.close().await;
    let _ = tokio::time::timeout(Duration::from_secs(3), robot_task).await;
}

#[tokio::test]
async fn offer_sdp_strips_send_source_attrs_and_preserves_required_lines() {
    let rtc = PreparedClientRtc::create_offer("127.0.0.1".parse().unwrap(), false)
        .await
        .unwrap();
    let sdp = rtc.offer_sdp();
    assert!(sdp.contains("a=group:BUNDLE "));
    assert!(sdp.contains("a=recvonly"));
    assert!(sdp.contains("H265/90000"));
    assert!(sdp.contains("a=rtcp-mux"));
    assert!(sdp.contains("a=fingerprint:sha-256 "));
    assert!(sdp.contains("a=candidate:"));
    assert!(sdp.contains("m=application 9 UDP/DTLS/SCTP webrtc-datachannel"));
    for forbidden in ["a=msid-semantic:", "a=msid:", "a=ssrc:", "a=ssrc-group:"] {
        assert!(!sdp.contains(forbidden), "unexpected {forbidden} in sanitized offer:\n{sdp}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn signaling_remote_close_fails_fast_and_preserves_timeline() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let tcp_port = listener.local_addr().unwrap().port();
    let (creds, psk) = BeniCredentials::generate_mock_pair("127.0.0.1", tcp_port);
    let srv_ctx = build_mock_psk_tls_server_ctx(psk).unwrap();

    let srv = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let tls = accept_psk_tls(&srv_ctx, tcp).await.unwrap();
        let (sig_peer, sig_port) = open_mock_zenoh_peer().await.unwrap();
        let offer_sub = sig_peer.declare_subscriber("app/sdk/webrtc/offer").await.unwrap();
        let pipe = tokio::spawn(async move {
            let ztcp = TcpStream::connect(("127.0.0.1", sig_port)).await.unwrap();
            let (mut zr, mut zw) = tokio::io::split(ztcp);
            let (mut tr, mut tw) = tokio::io::split(tls);
            tokio::select! {
                _ = tokio::io::copy(&mut tr, &mut zw) => {},
                _ = tokio::io::copy(&mut zr, &mut tw) => {},
            }
        });
        let _ = offer_sub.recv_async().await;
        // Simulate robot dropping TLS immediately without sending answer
        pipe.abort();
        let _ = sig_peer.close().await;
    });

    let t0 = std::time::Instant::now();
    let opts = ConnectOptions {
        enable_stereo: false,
        signaling_timeout: Duration::from_secs(10),
        ..Default::default()
    };
    let (err, tl) = BeniClientSession::connect_with_timeline(&creds, opts)
        .await
        .err()
        .expect("should fail when robot closes TLS without answer");
    assert!(
        t0.elapsed() < Duration::from_secs(4),
        "should fail fast on remote TLS close instead of waiting 10s (took {:?})",
        t0.elapsed()
    );
    assert_eq!(tl.stage, Some(ConnectionStage::Failed));
    assert!(tl.offer_sdp.is_some());
    assert!(!tl.signaling_wire_dumps.is_empty());
    assert!(
        format!("{err:#}").contains("remote closed signaling TLS"),
        "unexpected error: {err:#}"
    );
    let _ = srv.await;
}
