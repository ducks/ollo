use ollo::{provider::ProviderConfig, provider_bridge, store::Store};
use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    time::Duration,
};

#[test]
#[ignore = "requires loopback sockets"]
fn fixed_upstream_discards_worker_headers_and_journals_streams() {
    for case in ["complete", "interrupted", "http"] {
        let complete = case == "complete";
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = format!(
            "http://{}/v1/chat/completions",
            server.local_addr().unwrap()
        );
        let worker = std::thread::spawn(move || {
            let (mut socket, _) = server.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(socket.try_clone().unwrap());
            let mut headers = String::new();
            let mut len = 0;
            loop {
                let mut line = String::new();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap();
                }
                headers.push_str(&line);
            }
            assert!(!headers.to_lowercase().contains("worker-secret"));
            assert!(!headers.to_lowercase().contains("x-worker"));
            let mut body = vec![0; len];
            reader.read_exact(&mut body).unwrap();
            let req: Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(req["model"], "fixture");
            if case == "http" {
                socket.write_all(b"HTTP/1.1 503 Unavailable\r\nContent-Length: 7\r\nConnection: close\r\n\r\nprivate").unwrap();
                return;
            }
            let payload = if complete {
                "data: {\"choices\":[],\"usage\":{\"total_tokens\":3}}\n\ndata: [DONE]\n\n"
            } else {
                "data: {\"choices\":[]}\n\n"
            };
            write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",payload.len(),payload).unwrap();
        });
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("work");
        std::fs::create_dir(&workspace).unwrap();
        let mut store = Store::open(&root.path().join("db")).unwrap();
        let agent = store.create_agent("fixture", &workspace).unwrap();
        store
            .configure_provider(
                &agent,
                &ProviderConfig {
                    endpoint,
                    model: "fixture".into(),
                    credential_env: None,
                    max_output_tokens: 100,
                    timeout_seconds: 5,
                },
                1,
            )
            .unwrap();
        store.grant(&agent, "claux.worker").unwrap();
        let parent = store.propose(&agent, "claux.worker", json!({})).unwrap();
        let hash = store.actions(&agent).unwrap()[0]["action_hash"]
            .as_str()
            .unwrap()
            .to_owned();
        store
            .decide(&agent, &parent, &hash, true, i64::MAX)
            .unwrap();
        store.claim_action(&agent, &parent).unwrap();
        let body=json!({"model":"fixture","messages":[{"role":"user","content":"private"}],"max_tokens":20,"stream":true}).to_string();
        let request=format!("POST /v1/chat/completions HTTP/1.1\r\nHost: fake\r\nAuthorization: Bearer worker-secret\r\nX-Worker: secret\r\nContent-Length: {}\r\n\r\n{}",body.len(),body);
        let mut output = Vec::new();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let result = rt.block_on(provider_bridge::serve_one(
            &mut store,
            &agent,
            &parent,
            "claux.worker",
            request.as_bytes(),
            &mut output,
        ));
        worker.join().unwrap();
        if complete {
            assert!(result.is_ok(), "{result:?}");
            assert!(String::from_utf8(output).unwrap().contains("[DONE]"));
            let calls = store.model_calls(&agent).unwrap();
            assert_eq!(calls[0]["status"], "completed");
            assert_eq!(calls[0]["response"]["usage"]["total_tokens"], 3);
        } else {
            assert!(result.is_err());
            assert!(output.is_empty());
            let events = store.events(&agent).unwrap();
            let failure = &events.last().unwrap()["data"]["diagnostic"];
            if case == "http" {
                assert_eq!(failure, &json!({"kind":"http","status":503}));
            } else {
                assert_eq!(failure, &json!({"kind":"response_interrupted"}));
            }
            assert!(!json!(events).to_string().contains("private"));
            assert_eq!(store.inspect(&agent).unwrap().state, "needs_reconciliation");
            assert_eq!(
                store.model_calls(&agent).unwrap()[0]["status"],
                "outcome_unknown"
            );
        }
    }
}
