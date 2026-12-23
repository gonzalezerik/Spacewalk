use axum::{Json, Router, routing::post};
use brain::{
    clients::tts::QwenTts,
    services::{ServiceConfig, Tts},
};
use serde_json::Value;
#[tokio::test]
async fn upstream_wav_output_contract() {
    // Qwen3-TTS README custom voice example: sf.write("output_custom_voice.wav", wavs[0], sr).
    // https://github.com/QwenLM/Qwen3-TTS#custom-voice-generate
    // The agreed thin /synthesize wrapper returns those WAV bytes directly.
    let mut wav = std::io::Cursor::new(Vec::new());
    {
        let mut writer = hound::WavWriter::new(
            &mut wav,
            hound::WavSpec {
                channels: 1,
                sample_rate: 24000,
                bits_per_sample: 16,
                sample_format: hound::SampleFormat::Int,
            },
        )
        .unwrap();
        for sample in [100i16, -200, 300] {
            writer.write_sample(sample).unwrap();
        }
        writer.finalize().unwrap();
    }
    let bytes = wav.into_inner();
    let app = Router::new().route(
        "/synthesize",
        post(move |Json(v): Json<Value>| {
            let bytes = bytes.clone();
            async move {
                assert_eq!(v["text"], "Hello");
                ([("content-type", "audio/wav")], bytes)
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let mut client = QwenTts::new(ServiceConfig {
        enabled: true,
        endpoint,
        timeout_ms: 1000,
    })
    .unwrap();
    let pcm = client.synthesize("Hello").await.unwrap();
    assert_eq!(pcm.sample_rate, 24000);
    assert_eq!(pcm.samples, [100, -200, 300]);
    task.abort();
}
