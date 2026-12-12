#[cfg(test)]
mod tests {
    use backend_client::{BackendClient, MobileAddressPreference, PairingOfferRequest};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    async fn server(body: &str, status: u16) -> (BackendClient, tokio::task::JoinHandle<String>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let body = body.to_owned();
        let task = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            loop {
                let mut bytes = [0; 4096];
                let count = stream.read(&mut bytes).await.unwrap();
                request.extend_from_slice(&bytes[..count]);
                let text = String::from_utf8_lossy(&request);
                if let Some((headers, content)) = text.split_once("\r\n\r\n") {
                    let length = headers
                        .lines()
                        .find_map(|line| {
                            line.to_lowercase()
                                .strip_prefix("content-length: ")
                                .and_then(|n| n.parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    if content.len() >= length {
                        break;
                    }
                }
                assert_ne!(count, 0);
            }
            let response = format!("HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            stream.write_all(response.as_bytes()).await.unwrap();
            String::from_utf8(request).unwrap()
        });
        (backend_client::native_client(&url), task)
    }

    #[tokio::test]
    async fn offer_posts_exact_wire_fields_and_omits_unset_fields() {
        let (client, request) = server(r#"{"pairingUrl":"chro://pair?code=a","qrSvg":"","endpoint":"ws://host:6768","expiresAt":1}"#, 200).await;
        let offer = client
            .mobile_pairing_offer(&PairingOfferRequest::default())
            .await
            .unwrap();
        assert_eq!(offer.pairing_url, "chro://pair?code=a");
        let request = request.await.unwrap();
        assert!(request.starts_with("POST /rpc/mobile/pairing-offer HTTP/1.1"));
        assert_eq!(
            request.split_once("\r\n\r\n").unwrap().1,
            "{\"rotate\":false}"
        );
        assert_eq!(
            serde_json::to_value(PairingOfferRequest {
                address: Some("host".into()),
                rotate: true
            })
            .unwrap(),
            serde_json::json!({"address":"host","rotate":true})
        );
    }

    #[tokio::test]
    async fn preference_put_uses_camel_case_and_revoke_escapes_id() {
        let preference = MobileAddressPreference {
            custom_addresses: vec!["mac.ts.net".into()],
            selected_custom_address: Some("mac.ts.net".into()),
        };
        let body = serde_json::to_string(&preference).unwrap();
        let (client, request) = server(&body, 200).await;
        assert_eq!(
            client
                .update_mobile_address_preference(&preference)
                .await
                .unwrap(),
            preference
        );
        let request = request.await.unwrap();
        assert!(request.starts_with("PUT /rpc/mobile/address-preference "));
        assert!(request.contains("\"selectedCustomAddress\""));
        let (client, request) = server("{}", 200).await;
        assert!(uuid::Uuid::parse_str("a/b c").is_err());
        client
            .revoke_mobile_device(uuid::Uuid::nil())
            .await
            .unwrap();
        assert!(request
            .await
            .unwrap()
            .starts_with("DELETE /rpc/mobile/devices/00000000-0000-0000-0000-000000000000 "));
    }

    #[tokio::test]
    async fn errors_show_server_message_without_json() {
        let (client, request) = server(
            r#"{"error":{"code":"invalid_address","message":"contains a space"}}"#,
            400,
        )
        .await;
        let error = client.mobile_devices().await.unwrap_err().to_string();
        assert!(error.ends_with(": contains a space"));
        assert!(!error.contains("invalid_address"));
        request.await.unwrap();
    }

    #[tokio::test]
    async fn get_routes_and_unknown_address_kinds_remain_readable() {
        let (client, request) = server(
            r#"{"addresses":[{"address":"host","kind":"future","label":"New"}]}"#,
            200,
        )
        .await;
        assert_eq!(
            client.mobile_interfaces().await.unwrap().addresses[0].kind,
            "future"
        );
        assert!(request
            .await
            .unwrap()
            .starts_with("GET /rpc/mobile/interfaces "));
        let (client, request) = server(
            r#"{"devices":[{"id":"00000000-0000-0000-0000-000000000001","name":"Phone","pairedAt":1}]}"#,
            200,
        )
        .await;
        assert_eq!(
            client.mobile_devices().await.unwrap().devices[0].last_seen_at,
            None
        );
        assert!(request
            .await
            .unwrap()
            .starts_with("GET /rpc/mobile/devices "));
        let (client, request) = server(
            r#"{"customAddresses":[],"selectedCustomAddress":null}"#,
            200,
        )
        .await;
        assert_eq!(
            client.mobile_address_preference().await.unwrap(),
            MobileAddressPreference::default()
        );
        assert!(request
            .await
            .unwrap()
            .starts_with("GET /rpc/mobile/address-preference "));
    }
}
