//! Command-line parsing.

use std::ffi::OsString;
use std::time::Duration;

pub const USAGE: &str = "\
Usage: amdtop [OPTIONS]

Without options, open the interactive monitor.

Snapshots:
  --print              Print one snapshot and exit
  --json               Print one JSON object and exit
  --all                Include processes that do not use the GPU
  --no-processes       Leave out processes
  --detail             Add owner, thread count and command line to processes
                       (command lines can contain secrets)
  --interval SECONDS   Time between --json samples, 0.5 to 3600 (default 1)
  --count N            Number of --json objects, one per line (default 1)

Options:
  -h, --help           Print help
  -V, --version        Print version";

const MIN_INTERVAL: f64 = 0.5;
const MAX_INTERVAL: f64 = 3600.0;

#[derive(Debug, PartialEq)]
pub enum Command {
    Monitor,
    Help,
    Version,
    Snapshot(SnapshotOptions),
}

#[derive(Clone, Debug, PartialEq)]
pub struct SnapshotOptions {
    pub json: bool,
    pub all: bool,
    pub processes: bool,
    pub detail: bool,
    pub interval: Duration,
    pub count: u32,
}

pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Command, String> {
    let (mut print, mut json) = (false, false);
    let mut options = SnapshotOptions {
        json: false,
        all: false,
        processes: true,
        detail: false,
        interval: Duration::from_secs(1),
        count: 1,
    };
    // The last snapshot-only and JSON-only options seen, for error messages.
    let (mut modifier, mut json_modifier) = (None, None);

    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let arg = arg.to_string_lossy().into_owned();
        let (name, attached) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value.to_string())),
            _ => (arg.as_str(), None),
        };
        if attached.is_some() && !matches!(name, "--interval" | "--count") {
            return Err(format!("unknown option: {arg}"));
        }
        let mut value = || {
            attached
                .clone()
                .or_else(|| Some(args.next()?.to_string_lossy().into_owned()))
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match name {
            "-h" | "--help" => return Ok(Command::Help),
            "-V" | "--version" => return Ok(Command::Version),
            "--print" => print = true,
            "--json" => json = true,
            "--all" => {
                options.all = true;
                modifier = Some("--all");
            }
            "--no-processes" => {
                options.processes = false;
                modifier = Some("--no-processes");
            }
            "--detail" => {
                options.detail = true;
                modifier = Some("--detail");
            }
            "--interval" => {
                options.interval = parse_interval(&value()?)?;
                json_modifier = Some("--interval");
            }
            "--count" => {
                options.count = parse_count(&value()?)?;
                json_modifier = Some("--count");
            }
            _ => return Err(format!("unknown option: {arg}")),
        }
    }

    if print && json {
        return Err("use either --print or --json".into());
    }
    if let Some(name) = json_modifier.filter(|_| !json) {
        return Err(format!("{name} needs --json"));
    }
    if let Some(name) = modifier.filter(|_| !print && !json) {
        return Err(format!("{name} needs --print or --json"));
    }
    if !options.processes && (options.all || options.detail) {
        return Err("--no-processes cannot be combined with --all or --detail".into());
    }
    if !print && !json {
        return Ok(Command::Monitor);
    }
    options.json = json;
    Ok(Command::Snapshot(options))
}

fn parse_interval(text: &str) -> Result<Duration, String> {
    text.parse::<f64>()
        .ok()
        .filter(|seconds| (MIN_INTERVAL..=MAX_INTERVAL).contains(seconds))
        .map(Duration::from_secs_f64)
        .ok_or_else(|| format!("invalid --interval: {text} (use 0.5 to 3600 seconds)"))
}

fn parse_count(text: &str) -> Result<u32, String> {
    text.parse()
        .ok()
        .filter(|&count| count > 0)
        .ok_or_else(|| format!("invalid --count: {text} (use 1 or more)"))
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{Command, SnapshotOptions, parse};

    fn run(args: &str) -> Result<Command, String> {
        parse(args.split_whitespace().map(Into::into))
    }

    fn snapshot(args: &str) -> SnapshotOptions {
        match run(args) {
            Ok(Command::Snapshot(options)) => options,
            other => panic!("{args}: {other:?}"),
        }
    }

    #[test]
    fn no_options_open_the_monitor() {
        assert_eq!(run(""), Ok(Command::Monitor));
        assert_eq!(run("-h"), Ok(Command::Help));
        assert_eq!(run("--json --help"), Ok(Command::Help));
        assert_eq!(run("--version"), Ok(Command::Version));
    }

    #[test]
    fn snapshots_default_to_one_sample_of_gpu_clients() {
        let options = snapshot("--print");
        assert!(!options.json && !options.all && options.processes && !options.detail);
        assert_eq!(
            (options.interval, options.count),
            (Duration::from_secs(1), 1)
        );
        assert!(snapshot("--json").json);
    }

    #[test]
    fn snapshot_options_are_applied_in_any_order() {
        let options = snapshot("--count 60 --all --json --interval=0.5 --detail");
        assert!(options.json && options.all && options.detail);
        assert_eq!(
            (options.interval, options.count),
            (Duration::from_millis(500), 60)
        );
        assert!(!snapshot("--json --no-processes").processes);
    }

    #[test]
    fn invalid_options_are_rejected() {
        for (args, message) in [
            ("--nope", "unknown option: --nope"),
            ("extra", "unknown option: extra"),
            ("--json=1", "unknown option: --json=1"),
            ("--print --json", "either --print or --json"),
            ("--all", "--all needs"),
            ("--print --count 2", "--count needs --json"),
            ("--interval 1", "--interval needs --json"),
            ("--json --count", "--count needs a value"),
            ("--json --count 0", "invalid --count: 0"),
            ("--json --count x", "invalid --count: x"),
            ("--json --interval 0.1", "invalid --interval: 0.1"),
            ("--json --interval nan", "invalid --interval: nan"),
            ("--json --interval 9999", "invalid --interval: 9999"),
            ("--json --all --no-processes", "cannot be combined"),
        ] {
            let error = run(args).expect_err(args);
            assert!(error.contains(message), "{args}: {error}");
        }
    }
}
