//! 集成测试链接正常编译的 fm-core。每个开关在单独的子进程中设置。
use fm_core::{ConflictChoice, OpObserver, OpOutcome, OpProgress, OpTask, TaskRunner};
use std::{fs, os::unix::fs::MetadataExt, process::Command};

struct Observer;
impl OpObserver for Observer {
    fn on_started(&self, _: String, _: u64) {}
    fn on_progress(&self, _: OpProgress) {}
    fn on_conflict(&self, _: String, _: String) -> ConflictChoice {
        ConflictChoice::Cancel
    }
    fn on_finished(&self, _: OpOutcome) {}
}

#[test]
fn normal_library_ignores_move_faults() {
    if std::env::var_os("FERRY_TEST_CHILD").is_none() {
        for key in ["FERRY_FORCE_CROSS_VOLUME", "FERRY_FAIL_LANDING"] {
            let child = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "normal_library_ignores_move_faults"])
                .env("FERRY_TEST_CHILD", "1")
                .env(key, "1")
                .output()
                .unwrap();
            assert!(child.status.success(), "{key}: {child:?}");
        }
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("source");
    let destination = tmp.path().join("destination");
    fs::write(&source, b"same device").unwrap();
    let inode = fs::metadata(&source).unwrap().ino();
    let result = TaskRunner::new().run(
        &OpTask::Move {
            sources: vec![source],
            destination: destination.clone(),
        },
        &Observer,
    );
    assert!(matches!(result, OpOutcome::Done { .. }), "{result:?}");
    assert_eq!(fs::metadata(destination).unwrap().ino(), inode);
}
