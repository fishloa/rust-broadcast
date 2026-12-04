use multimux::config::{Config, InputSpec};

fn main() {
    let config = Config::from_json_file(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/multi-output.json"),
    )
    .expect("the shipped config parses");
    config.validate().expect("the shipped config is valid");
    println!("{} routes", config.routes.len());
    assert!(matches!(config.routes[0].input, InputSpec::Rtsp { .. }));
}
