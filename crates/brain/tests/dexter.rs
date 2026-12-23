use axum::{
    Router,
    extract::{
        State,
        ws::{Message, WebSocketUpgrade},
    },
    routing::get,
};
use brain::{
    clients::dexter::Dexter,
    services::{Grounder, ServiceConfig},
};
use serde::Deserialize;
use serde_json::{Value, json};
#[derive(Deserialize)]
struct Packet {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default, with = "serde_bytes")]
    frame: Vec<u8>,
}
#[tokio::test]
async fn upstream_msgpack_handshake_and_coordinates() {
    // Upstream messages.py: "return msgpack.packb({\"type\": message_type.value, **message.to_map()})".
    // https://github.com/Steelman-Labs/dexter/blob/main/src/interfaces/vla_protocol/messages.py
    // Fixture uses ActionsMessage rows; screen.py norm_to_screen maps normalized values through the capture rect.
    async fn upgrade(
        State(bad): State<bool>,
        ws: WebSocketUpgrade,
    ) -> impl axum::response::IntoResponse {
        ws.on_upgrade(move|mut ws|async move{
        for (expected,reply) in [
            ("config",json!({"type":"server_config","protocol_version":106})),
            ("view",json!({"type":"view_set","capture":{"x":0,"y":0,"w":100,"h":80}})),
            ("warmup",json!({"type":"warmup_done"})),
            ("session_begin",json!({"type":"session_ready","session_id":"ground"})),
            ("instruction",Value::Null),
            ("obs",if bad {json!({"type":"actions","session_id":"wrong","rows":[[0.5,0.5,0,0,0]],"first_frame_id":1,"read_frame_id":0})}else{serde_json::from_str(include_str!("fixtures/dexter-actions.json")).unwrap()}),
            ("session_end",json!({"type":"session_ended","session_id":"ground"})),
        ] {
            let Some(Ok(Message::Binary(bytes)))=ws.recv().await else{return};let p:Packet=rmp_serde::from_slice(&bytes).unwrap();assert_eq!(p.kind,expected);if expected=="obs"||expected=="warmup" {assert!(p.frame.starts_with(&[255,216]));}
            if !reply.is_null() && ws.send(Message::Binary(rmp_serde::to_vec_named(&reply).unwrap().into())).await.is_err(){return;}
        }
    })
    }
    for bad in [false, true] {
        let app = Router::new().route("/ws", get(upgrade)).with_state(bad);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("ws://{}/ws", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let mut client = Dexter::new(ServiceConfig {
            enabled: true,
            endpoint,
            timeout_ms: 1000,
        })
        .unwrap();
        let frame = protocol::Frame {
            rgb: vec![128; 100 * 80 * 3],
            width: 100,
            height: 80,
            timestamp: 1,
        };
        let result = client.ground("Open folder", &frame).await;
        if bad {
            assert!(result.is_err());
        } else {
            let p = result.unwrap();
            assert_eq!((p.x, p.y), (50., 60.));
        }
        task.abort();
    }
}
