//! Checks on the backend's index of processes using a device.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use libamdgpu_top::stat::ProcInfo;

/// Bring the file descriptors of known clients up to date. The index is up to
/// five seconds old, and the backend reports a closed client as using zero
/// memory. A closed descriptor also makes it skip the process's later ones.
///
/// Only a process that closed one is searched for replacements. New processes
/// wait for the next index.
pub fn refresh(proc: &Path, index: &mut Vec<ProcInfo>, device: &[&Path]) {
    index.retain_mut(|process| {
        let directory = proc.join(process.pid.to_string()).join("fd");
        let current = |fd: &i32| match fs::read_link(directory.join(fd.to_string())) {
            Ok(link) => device.iter().any(|path| link.starts_with(path)),
            Err(error) => error.kind() == ErrorKind::PermissionDenied,
        };
        if !process.fds.iter().all(current) {
            process.fds = open_descriptors(&directory);
            process.fds.retain(current);
        }
        !process.fds.is_empty()
    });
}

fn open_descriptors(directory: &Path) -> Vec<i32> {
    fs::read_dir(directory).map_or_else(
        |_| Vec::new(),
        |entries| {
            entries
                .flatten()
                .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
                .collect()
        },
    )
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::Path;

    use libamdgpu_top::stat::ProcInfo;

    use super::refresh;

    #[test]
    fn closed_descriptors_are_dropped_or_replaced() {
        let proc = std::env::temp_dir().join(format!("amdtop-clients-{}", std::process::id()));
        let open = |pid: i32, fd: i32, target: &str| {
            let directory = proc.join(format!("{pid}/fd"));
            fs::create_dir_all(&directory).expect("create fixture");
            symlink(target, directory.join(fd.to_string())).expect("create descriptor");
        };
        // 10 closed one of its handles, 20 closed its only one, 30 reused the
        // number for a file, 40 exited, and 50 opened a new handle before closing
        // its old one.
        open(10, 6, "/dev/dri/renderD128");
        open(10, 7, "/dev/dri/card1");
        open(20, 3, "/dev/null");
        open(30, 5, "/tmp/file");
        open(50, 0, "/dev/null");
        open(50, 9, "/dev/dri/renderD128");
        let process = |pid, fds: &[i32]| ProcInfo {
            pid,
            fds: fds.to_vec(),
            ..ProcInfo::default()
        };
        let mut index = vec![
            process(10, &[5, 6, 7]),
            process(20, &[5]),
            process(30, &[5]),
            process(40, &[5]),
            process(50, &[5]),
        ];

        let device = [
            Path::new("/dev/dri/renderD128"),
            Path::new("/dev/dri/card1"),
        ];
        refresh(&proc, &mut index, &device);
        fs::remove_dir_all(&proc).expect("remove fixture");

        for process in &mut index {
            process.fds.sort_unstable();
        }
        let left: Vec<_> = index.into_iter().map(|p| (p.pid, p.fds)).collect();
        assert_eq!(left, [(10, vec![6, 7]), (50, vec![9])]);
    }
}
