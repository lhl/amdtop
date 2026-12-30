//! Checks on the backend's index of processes using a device.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use libamdgpu_top::stat::ProcInfo;

/// Forget file descriptors that no longer point at the device. The index is up
/// to five seconds old, and the backend reports a closed client as using zero
/// memory. A closed descriptor also makes it skip the process's later ones.
pub fn drop_closed(proc: &Path, index: &mut Vec<ProcInfo>, device: &[&Path]) {
    index.retain_mut(|process| {
        let directory = proc.join(process.pid.to_string()).join("fd");
        process
            .fds
            .retain(|fd| match fs::read_link(directory.join(fd.to_string())) {
                Ok(link) => device.iter().any(|path| link.starts_with(path)),
                Err(error) => error.kind() == ErrorKind::PermissionDenied,
            });
        !process.fds.is_empty()
    });
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::symlink;
    use std::path::Path;

    use libamdgpu_top::stat::ProcInfo;

    use super::drop_closed;

    #[test]
    fn closed_and_reused_descriptors_are_dropped() {
        let proc = std::env::temp_dir().join(format!("amdtop-clients-{}", std::process::id()));
        let open = |pid: i32, fd: i32, target: &str| {
            let directory = proc.join(format!("{pid}/fd"));
            fs::create_dir_all(&directory).expect("create fixture");
            symlink(target, directory.join(fd.to_string())).expect("create descriptor");
        };
        // 10 closed one of its handles, 20 closed its only one, 30 reused the
        // number for a file, and 40 exited.
        open(10, 6, "/dev/dri/renderD128");
        open(10, 7, "/dev/dri/card1");
        open(20, 3, "/dev/null");
        open(30, 5, "/tmp/file");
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
        ];

        let device = [
            Path::new("/dev/dri/renderD128"),
            Path::new("/dev/dri/card1"),
        ];
        drop_closed(&proc, &mut index, &device);
        fs::remove_dir_all(&proc).expect("remove fixture");

        let left: Vec<_> = index.into_iter().map(|p| (p.pid, p.fds)).collect();
        assert_eq!(left, [(10, vec![6, 7])]);
    }
}
