#![cfg(unix)]

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use phone_cli::domain::{CallId, CallRequest};
use phone_cli::journal::{read, Record};

struct Fixture {
    _temporary: tempfile::TempDir,
    config: PathBuf,
    root: PathBuf,
    identity: age::x25519::Identity,
}

impl Fixture {
    fn new(script: &str) -> Self {
        let temporary = tempfile::tempdir().expect("test fixture should succeed");
        let directory = temporary.path().canonicalize().expect("test fixture should succeed");
        let root = directory.join("calls");
        let script_path = directory.join("worker.sh");
        std::fs::write(&script_path, script).expect("test fixture should succeed");
        let identity = age::x25519::Identity::generate();
        let config = directory.join("config.toml");
        std::fs::write(
            &config,
            format!(
                "transcript_recipient = {:?}\nstate_dir = {:?}\nworker_command = '/bin/sh'\nworker_args = [{:?}]\n[livekit]\nurl = 'wss://test.livekit.cloud'\nsip_trunk_id = 'test-trunk'\n",
                identity.to_public().to_string(), root, script_path
            ),
        ).expect("test fixture should succeed");
        Self {
            _temporary: temporary,
            config,
            root,
            identity,
        }
    }

    fn run(&self, id: &CallId, approve: bool) -> Output {
        let request = CallRequest {
            call_id: id.clone(),
            destination: "+12125550100".into(),
            task: "Private opening hours request".into(),
            caller_name: "Test Caller".into(),
            max_duration_seconds: 30,
        };
        let mut command = Command::new(env!("CARGO_BIN_EXE_phone"));
        command
            .env_remove("PHONE_CONFIG")
            .env_remove("PHONE_STATE_DIR")
            .env_remove("PHONE_SUPERVISOR_PID")
            .env("PHONE_MODEL_API_KEY", "test-model-key")
            .env("LIVEKIT_PHONE_BACKEND_REASONING_EFFORT", "low")
            .env("OPENAI_API_KEY", "unrelated-ambient-key")
            .env("PHONE_TRANSCRIPT_IDENTITY", "private-identity-must-not-reach-worker")
            .args(["--json", "--config"])
            .arg(&self.config)
            .args(["run", "--request-stdin"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if approve {
            command.arg("--approve");
        }
        let mut child = command.spawn().expect("test fixture should succeed");
        let bytes = serde_json::to_vec(&request).expect("test fixture should succeed");
        let mut stdin = child.stdin.take().expect("test fixture should succeed");
        let _ = stdin.write_all(&bytes);
        drop(stdin);
        child.wait_with_output().expect("test fixture should succeed")
    }
}

#[test]
fn updating_an_ended_call_does_not_dial_or_claim_delivery() {
    let fixture = Fixture::new("exit 99");
    let result = Command::new(env!("CARGO_BIN_EXE_phone"))
        .args(["--config"])
        .arg(&fixture.config)
        .args(["update", "finished-call", "Proceed once."])
        .output()
        .expect("run phone update");
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("no active update listener"));
    assert!(!fixture.root.exists());
}

#[test]
fn completed_call_keeps_sensitive_text_encrypted_and_refuses_duplicate_id() {
    let fixture = Fixture::new(
        r#"
read request
[ "$OPENAI_API_KEY" = test-model-key ] || exit 20
[ -z "${PHONE_MODEL_API_KEY+x}" ] || exit 21
[ -z "${PHONE_TRANSCRIPT_IDENTITY+x}" ] || exit 22
printf '%s\n' '{"protocol_version":1,"type":"ready"}'
printf '%s\n' '{"protocol_version":1,"type":"dialing"}'
printf '%s\n' '{"protocol_version":1,"type":"connected"}'
printf '%s\n' '{"protocol_version":1,"type":"transcript","speaker":"recipient","text":"Private business answer","timestamp_ms":123,"interrupted":false}'
printf '%s\n' '{"protocol_version":1,"type":"completed","reason":"completed","remote_hangup_confirmed":true,"summary":"Private answer summary"}'
"#,
    );
    let id = CallId::new();
    let output = fixture.run(&id, true);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let text = String::from_utf8(output.stdout).expect("test fixture should succeed");
    assert!(!text.contains("Private"));
    assert!(!text.contains("12125550100"));
    assert!(text.contains("\"remote_hangup_confirmed\":true"));
    let records = read(&fixture.root, &id, &fixture.identity).expect("test fixture should succeed");
    assert!(matches!(
        records.first().map(|record| &record.record),
        Some(Record::Intent(_))
    ));
    assert!(
        matches!(records.last().map(|record| &record.record), Some(Record::Outcome(outcome)) if outcome.remote_hangup_confirmed)
    );
    let second = fixture.run(&id, true);
    assert!(!second.status.success());
    assert!(String::from_utf8_lossy(&second.stderr).contains("refusing to dial again"));
}

#[test]
fn gpt_live_worker_receives_selected_models_and_only_its_model_credential() {
    let fixture = Fixture::new(
        r#"
read request
[ "$LIVEKIT_PHONE_VOICE_ENGINE" = gpt_live ] || exit 20
[ "$LIVEKIT_PHONE_REALTIME_MODEL" = gpt-live-1 ] || exit 21
[ "$LIVEKIT_PHONE_BACKEND_MODEL" = gpt-6-astra ] || exit 22
[ "$OPENAI_API_KEY" = test-model-key ] || exit 23
[ -z "${PHONE_MODEL_API_KEY+x}" ] || exit 24
[ -z "${PHONE_TRANSCRIPT_IDENTITY+x}" ] || exit 25
[ "$LIVEKIT_PHONE_BACKEND_REASONING_EFFORT" = xhigh ] || exit 26
[ "$LIVEKIT_PHONE_VOICE" = cedar ] || exit 27
printf '%s\n' '{"protocol_version":1,"type":"ready"}'
printf '%s\n' '{"protocol_version":1,"type":"dialing"}'
printf '%s\n' '{"protocol_version":1,"type":"connected"}'
printf '%s\n' '{"protocol_version":1,"type":"completed","reason":"completed","remote_hangup_confirmed":true}'
"#,
    );
    let mut config = std::fs::OpenOptions::new()
        .append(true)
        .open(&fixture.config)
        .expect("fixture config");
    writeln!(
        config,
        "voice_engine = 'gpt_live'\nrealtime_model = 'gpt-live-1'\nbackend_model = 'gpt-6-astra'\nbackend_reasoning_effort = 'xhigh'\nvoice = 'cedar'"
    )
    .expect("voice configuration");
    let output = fixture.run(&CallId::new(), true);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(!String::from_utf8_lossy(&output.stdout).contains("test-model-key"));
}

#[test]
fn doctor_requires_model_credentials_without_an_explicit_voice_engine() {
    let fixture = Fixture::new("exit 98\n");
    let mut command = Command::new(env!("CARGO_BIN_EXE_phone"));
    command
        .env_remove("PHONE_STATE_DIR")
        .env_remove("PHONE_MODEL_API_KEY")
        .env_remove("OPENAI_API_KEY")
        .env("PHONE_API_KEY", "test-transport-key")
        .env("PHONE_API_SECRET", "test-transport-secret")
        .args(["--json", "--config"])
        .arg(&fixture.config)
        .arg("doctor");
    let missing = command.output().expect("run doctor without model credentials");
    assert!(
        !missing.status.success(),
        "transport credentials alone cannot make a call"
    );
    for name in ["OPENAI_API_KEY", "PHONE_MODEL_API_KEY"] {
        let present = command
            .env(name, "test-model-key")
            .output()
            .expect("run doctor with model credentials");
        assert!(present.status.success(), "{}", String::from_utf8_lossy(&present.stderr));
        assert!(!String::from_utf8_lossy(&present.stdout).contains("test-model-key"));
        command.env_remove(name);
    }
    assert!(!fixture.root.exists(), "doctor must not create call state");
}

#[test]
fn malformed_worker_output_preserves_unknown_remote_state_without_echoing_it() {
    let fixture = Fixture::new("read request\nprintf '%s\\n' 'secret credential malformed event'\n");
    let id = CallId::new();
    let output = fixture.run(&id, true);
    assert!(!output.status.success());
    let text = String::from_utf8(output.stdout).expect("test fixture should succeed");
    assert!(text.contains("\"status\":\"failed\""));
    assert!(text.contains("\"remote_hangup_confirmed\":false"));
    assert!(!text.contains("credential"));
    assert!(!String::from_utf8_lossy(&output.stderr).contains("credential"));
    assert!(read(&fixture.root, &id, &fixture.identity).is_ok());
}

#[test]
fn missing_approval_does_not_create_call_state() {
    let fixture = Fixture::new("exit 98\n");
    let output = fixture.run(&CallId::new(), false);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("explicit approval"));
    assert!(!fixture.root.exists());
}

#[test]
fn approval_requested_mid_call_cancels_and_retains_that_reason() {
    let fixture = Fixture::new(
        r#"
read request
printf '%s\n' '{"protocol_version":1,"type":"ready"}'
printf '%s\n' '{"protocol_version":1,"type":"approval_required","reason":"A purchase is required"}'
read cancel
case "$cancel" in *'"type":"cancel"'*) ;; *) exit 19 ;; esac
printf '%s\n' '{"protocol_version":1,"type":"completed","reason":"cancelled","remote_hangup_confirmed":true}'
"#,
    );
    let output = fixture.run(&CallId::new(), true);
    assert!(!output.status.success());
    let text = String::from_utf8(output.stdout).expect("test fixture should succeed");
    assert!(text.contains("\"status\":\"approval_required\""));
    assert!(text.contains("\"remote_hangup_confirmed\":true"));
}

#[test]
fn losing_the_supervisor_cancels_the_real_cli_worker() {
    use std::time::{Duration, Instant};

    let fixture = Fixture::new("");
    let directory = fixture.config.parent().expect("fixture parent");
    let ready = directory.join("ready");
    let phone_pid = directory.join("phone.pid");
    let script = format!(
        r#"
read request
printf '%s\n' '{{"protocol_version":1,"type":"ready"}}'
printf '%s\n' '{{"protocol_version":1,"type":"dialing"}}'
printf '%s\n' '{{"protocol_version":1,"type":"connected"}}'
printf ready > '{}'
read cancel
case "$cancel" in *'"type":"cancel"'*) ;; *) exit 19 ;; esac
printf '%s\n' '{{"protocol_version":1,"type":"completed","reason":"cancelled","remote_hangup_confirmed":true}}'
"#,
        ready.display()
    );
    std::fs::write(directory.join("worker.sh"), script).expect("worker fixture");
    let id = CallId::new();
    let request = CallRequest {
        call_id: id.clone(),
        destination: "+12125550100".into(),
        task: "Test call".into(),
        caller_name: "Test".into(),
        max_duration_seconds: 30,
    };
    let input = directory.join("request.json");
    std::fs::write(&input, serde_json::to_vec(&request).expect("request JSON")).expect("synthetic request fixture");
    let mut supervisor = Command::new("/bin/sh")
        .args([
            "-c",
            r#"PHONE_SUPERVISOR_PID=$$ "$1" --config "$2" --json run --approve --request-stdin < "$3" &
printf '%s' "$!" > "$4"
wait"#,
            "phone-test-supervisor",
        ])
        .arg(env!("CARGO_BIN_EXE_phone"))
        .arg(&fixture.config)
        .arg(input)
        .arg(&phone_pid)
        .env_remove("PHONE_CONFIG")
        .env_remove("PHONE_STATE_DIR")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("supervisor fixture");
    let ready_deadline = Instant::now() + Duration::from_secs(5);
    while !ready.exists() && Instant::now() < ready_deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    supervisor.kill().expect("kill supervisor");
    supervisor.wait().expect("reap supervisor");
    let was_ready = ready.exists();
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut confirmed = false;
    while Instant::now() < deadline {
        if let Ok(records) = read(&fixture.root, &id, &fixture.identity) {
            if matches!(records.last().map(|record| &record.record), Some(Record::Outcome(outcome)) if outcome.reason == phone_cli::domain::TerminationReason::Cancelled && outcome.remote_hangup_confirmed)
            {
                confirmed = true;
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    if !confirmed {
        if let Ok(pid) = std::fs::read_to_string(phone_pid).unwrap_or_default().parse::<i32>() {
            // Test cleanup only: the CLI's handler cancels and reaps its worker.
            unsafe {
                libc::kill(pid, libc::SIGTERM);
            }
        }
    }
    assert!(was_ready, "worker must connect before terminating its supervisor");
    assert!(
        confirmed,
        "supervisor death must cause confirmed cancellation within five seconds"
    );
}
