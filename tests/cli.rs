use std::io::{BufRead, BufReader};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

fn amdtop() -> Command {
    Command::new(env!("CARGO_BIN_EXE_amdtop"))
}

#[test]
fn version_reports_package_name_and_version() {
    let output = amdtop()
        .arg("--version")
        .output()
        .expect("failed to run amdtop --version");

    assert!(output.status.success());
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        format!("amdtop {}\n", env!("CARGO_PKG_VERSION"))
    );
    assert!(output.stderr.is_empty());
}

#[test]
fn help_describes_the_amdtop_command() {
    let output = amdtop()
        .arg("--help")
        .output()
        .expect("failed to run amdtop --help");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.starts_with(&format!("amdtop {}\n", env!("CARGO_PKG_VERSION"))));
    assert!(stdout.contains("Usage: amdtop [OPTIONS]"));
    for option in ["--print", "--json", "--interval", "--count", "--version"] {
        assert!(stdout.contains(option), "{option}");
    }
    assert!(output.stderr.is_empty());
}

#[test]
fn unknown_options_fail_without_initializing_the_tui() {
    let output = amdtop()
        .arg("--not-an-option")
        .output()
        .expect("failed to run amdtop with an invalid option");

    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("unknown option: --not-an-option"));
}

/// Run without a terminal and with an empty config directory, and check that
/// nothing was written to it.
fn snapshot(name: &str, args: &[&str]) -> Output {
    let config = std::env::temp_dir().join(format!("amdtop-cli-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&config).expect("create config directory");
    let output = amdtop()
        .args(args)
        .env("XDG_CONFIG_HOME", &config)
        .env("HOME", &config)
        .stdin(Stdio::null())
        .output()
        .expect("failed to run amdtop");
    let written = std::fs::read_dir(&config).expect("list config").count();
    std::fs::remove_dir_all(&config).expect("remove config directory");
    assert_eq!(written, 0, "snapshots must not write settings");
    output
}

#[test]
fn json_writes_one_object_per_line() {
    let output = snapshot("json", &["--json", "--interval", "0.5", "--count", "2"]);
    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8(output.stdout).expect("UTF-8");
    assert!(!stdout.contains('\x1b'));

    let records: Vec<Value> = stdout
        .lines()
        .map(|line| serde_json::from_str(line).expect("valid JSON"))
        .collect();
    assert_eq!(records.len(), 2);
    for record in records {
        assert_eq!(record["schema_version"], 1);
        assert!(record["interval_seconds"].as_f64().expect("interval") >= 0.5);
        assert!(record["memory"]["total_bytes"].as_u64().expect("memory") > 0);
        assert!(record["gpus"].is_array());
        assert!(record["processes"].is_array());
    }
}

#[test]
fn all_processes_are_listed_and_commands_need_detail() {
    let list = |name, args: &[&str]| {
        let output = snapshot(name, args);
        assert_eq!(output.status.code(), Some(0));
        let record: Value = serde_json::from_slice(&output.stdout).expect("valid JSON");
        record["processes"].as_array().expect("processes").clone()
    };
    let own = |processes: Vec<Value>| {
        processes
            .into_iter()
            .find(|process| process["pid"] == std::process::id())
            .expect("this test in the process list")
    };
    let plain = own(list("all", &["--json", "--all"]));
    assert!(plain["rss_bytes"].as_u64().expect("RSS") > 0);
    assert!(plain.get("command").is_none());
    let detailed = own(list("detail", &["--json", "--all", "--detail"]));
    assert!(detailed["command"].is_string());
}

#[test]
fn print_is_plain_text() {
    let output = snapshot("print", &["--print", "--no-processes"]);
    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8(output.stdout).expect("UTF-8");
    assert!(stdout.starts_with("amdtop "));
    assert!(stdout.contains("\nMEM "));
    assert!(!stdout.contains('\x1b'));
    assert!(!stdout.contains("PID"));
}

#[test]
fn a_reader_that_closes_early_ends_the_run() {
    let mut child = amdtop()
        .args(["--json", "--interval", "0.5", "--count", "3600"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to run amdtop");
    let mut line = String::new();
    // The reader, and with it the pipe, is dropped after one line.
    BufReader::new(child.stdout.take().expect("stdout"))
        .read_line(&mut line)
        .expect("read a line");
    assert!(line.ends_with("}\n"));

    let deadline = Instant::now() + Duration::from_secs(20);
    let status = loop {
        if let Some(status) = child.try_wait().expect("wait") {
            break status;
        }
        if Instant::now() > deadline {
            child.kill().expect("stop amdtop");
            panic!("amdtop kept running after its reader closed");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(status.code(), Some(0));
}
