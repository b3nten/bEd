use bedtime_git::{ErrorKind, history};
use std::{
    fs,
    path::PathBuf,
    process::{Command, Output},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

struct Repo(PathBuf);

impl Repo {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "bed-git-history-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        let repo = Self(root);
        repo.git(&["init", "-b", "main"]);
        repo.git(&["config", "user.name", "Bed Test"]);
        repo.git(&["config", "user.email", "bed@example.invalid"]);
        repo.git(&["config", "commit.gpgsign", "false"]);
        repo
    }

    fn command(&self, args: &[&str]) -> Output {
        Command::new("git")
            .arg("--literal-pathspecs")
            .arg("-C")
            .arg(&self.0)
            .args(args)
            .env("LC_ALL", "C")
            .env("GIT_EDITOR", "true")
            .output()
            .unwrap()
    }

    fn git(&self, args: &[&str]) -> Output {
        let out = self.command(args);
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        out
    }

    fn write(&self, path: &str, bytes: &[u8]) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn commit(&self, message: &str) -> String {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
        String::from_utf8(self.git(&["rev-parse", "HEAD"]).stdout)
            .unwrap()
            .trim()
            .to_owned()
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn history_reads_are_scoped_to_a_workspace_subfolder() {
    let repo = Repo::new();
    repo.write("outside/secret.txt", b"secret\n");
    repo.write("sub/inside.txt", b"inside\n");
    let base = repo.commit("Base");

    repo.git(&["mv", "outside/secret.txt", "sub/imported.txt"]);
    let moved_in = repo.commit("Move outside in");

    repo.git(&["mv", "sub/inside.txt", "outside/exported.txt"]);
    let moved_out = repo.commit("Move inside out");

    repo.write("outside/only.txt", b"only\n");
    let outside_only = repo.commit("Outside only");

    let sub = repo.0.join("sub");
    let canceled = Arc::new(AtomicBool::new(false));
    let root = fs::canonicalize(&repo.0).unwrap();

    // Scope resolution and containment.
    let scope = history::Scope::resolve(&sub, &canceled).unwrap();
    assert_eq!(scope.prefix(), "sub/");
    assert_eq!(scope.repository(), root.as_path());
    assert!(scope.contains("sub/imported.txt"));
    assert!(!scope.contains("outside/secret.txt"));
    assert!(!scope.contains("sub/../outside/secret.txt"));

    // Nested workspace directories pop the right number of path components.
    let deep = sub.join("deep");
    fs::create_dir_all(&deep).unwrap();
    let deep_scope = history::Scope::resolve(&deep, &canceled).unwrap();
    assert_eq!(deep_scope.prefix(), "sub/deep/");
    assert_eq!(deep_scope.repository(), root.as_path());

    // Log is limited to commits touching the workspace folder.
    let commits = history::log(&sub, 0, 100, &canceled).unwrap();
    let subjects: Vec<_> = commits.iter().map(|c| c.subject.as_str()).collect();
    assert!(subjects.contains(&"Move outside in"), "{subjects:?}");
    assert!(subjects.contains(&"Move inside out"), "{subjects:?}");
    assert!(!subjects.contains(&"Outside only"), "{subjects:?}");

    // Details drop outside paths and show crossing renames from the workspace side.
    let detail = history::detail(&sub, &moved_in, Some(&base), &canceled).unwrap();
    assert_eq!(detail.files.len(), 1, "{:?}", detail.files);
    assert_eq!(
        (
            detail.files[0].path.as_str(),
            detail.files[0].old_path.as_deref(),
            detail.files[0].status
        ),
        ("sub/imported.txt", None, 'A')
    );
    let detail = history::detail(&sub, &moved_out, Some(&moved_in), &canceled).unwrap();
    assert_eq!(detail.files.len(), 1, "{:?}", detail.files);
    assert_eq!(
        (
            detail.files[0].path.as_str(),
            detail.files[0].old_path.as_deref(),
            detail.files[0].status
        ),
        ("sub/inside.txt", None, 'D')
    );
    let detail = history::detail(&sub, &outside_only, Some(&moved_out), &canceled).unwrap();
    assert!(detail.files.is_empty(), "{:?}", detail.files);

    // A blob outside the workspace cannot be read; inside ones can.
    let err = history::file_at(&sub, &base, "outside/secret.txt", &canceled).unwrap_err();
    assert_eq!(err.kind, ErrorKind::PermissionDenied);
    let err = history::file_at(&sub, &base, "sub/../outside/secret.txt", &canceled).unwrap_err();
    assert_eq!(err.kind, ErrorKind::InvalidInput);
    let err = history::file_at(&sub, &base, "/outside/secret.txt", &canceled).unwrap_err();
    assert_eq!(err.kind, ErrorKind::InvalidInput);
    let err = history::file_at(&sub, &base, ".git/config", &canceled).unwrap_err();
    assert_eq!(err.kind, ErrorKind::InvalidInput);
    assert_eq!(
        history::file_at(&sub, &moved_in, "sub/imported.txt", &canceled).unwrap(),
        b"secret\n"
    );
    assert_eq!(
        history::file_at(&sub, &base, "sub/inside.txt", &canceled).unwrap(),
        b"inside\n"
    );

    // Opening the repository root keeps access to the whole repository.
    assert_eq!(
        history::file_at(&repo.0, &base, "outside/secret.txt", &canceled).unwrap(),
        b"secret\n"
    );
    let root_commits = history::log(&repo.0, 0, 100, &canceled).unwrap();
    assert!(
        root_commits
            .iter()
            .any(|commit| commit.subject == "Outside only")
    );
}
