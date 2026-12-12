#![cfg(unix)]

use std::fs;
use std::process::Command;

#[test]
fn tool_shell_receives_no_inherited_credentials() {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config");
    let workspace = dir.path().join("workspace");
    fs::create_dir(&config).unwrap();
    fs::create_dir(&workspace).unwrap();
    fs::write(
        config.join("config.toml"),
        "api_key_env = \"MODEL_AUTH_FIXTURE\"\ntool_env_allow = [\"BUILD_PROFILE_FIXTURE\", \"AWS_SECRET_ACCESS_KEY\"]\n",
    )
    .unwrap();
    let script = dir.path().join("script.json");
    fs::write(
        &script,
        serde_json::to_vec(&serde_json::json!([
            [{"type":"tool_use","id":"1","name":"shell","input":{
                "command":"test -z \"${MODEL_AUTH_FIXTURE+x}\" && test -z \"${OPENAI_API_KEY+x}\" && test -n \"${PATH:-}\" && test -z \"${AWS_SECRET_ACCESS_KEY+x}\" && test -z \"${SIGNING_PRIVATE_KEY+x}\" && test -z \"${OTHER_FIXTURE+x}\" && test \"${BUILD_PROFILE_FIXTURE:-}\" = fixture && touch scrubbed"
            }}],
            [{"type":"text","text":"Finished."}]
        ]))
        .unwrap(),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_eviq"))
        .args(["--print", "--mode", "full", "--dir"])
        .arg(&workspace)
        .arg("--script")
        .arg(script)
        .arg("Run the environment check.")
        .env("EVIQ_CONFIG_DIR", config)
        .env("EVIQ_DATA_DIR", dir.path().join("data"))
        .env("MODEL_AUTH_FIXTURE", "fixture")
        .env("OPENAI_API_KEY", "fixture")
        .env("AWS_SECRET_ACCESS_KEY", "fixture")
        .env("SIGNING_PRIVATE_KEY", "fixture")
        .env("BUILD_PROFILE_FIXTURE", "fixture")
        .env("OTHER_FIXTURE", "fixture")
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(workspace.join("scrubbed").exists(), "{}", String::from_utf8_lossy(&output.stdout));
}
