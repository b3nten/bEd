//! Classification of failed Git operations and the next steps they suggest.
//! One set of rules keeps explanations and panel remedies in agreement.

use crate::ErrorKind;

/// The kind of a failed Git operation, derived from the error and output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Failure {
    MissingProgram,
    PathspecChanged,
    IndexLocked,
    DivergentBranches,
    PushRejected,
    Authentication,
    RemoteUnreachable,
    NoUpstream,
    NoRemote,
    WouldOverwrite,
    Conflicts,
    Identity,
    NothingToCommit,
    Signing,
    HookRejected,
    CommitNoOutput,
    Busy,
    Unknown,
}

impl Failure {
    /// The explanation appended to the failed command's message, if any.
    pub(crate) fn message(self) -> Option<&'static str> {
        Some(match self {
            Self::MissingProgram => {
                "A required program wasn't found. Check that it's installed and on the PATH used by Git and its hooks"
            }
            Self::PathspecChanged => {
                "The selected files changed. Refresh and review the selection before trying again"
            }
            Self::IndexLocked => {
                "Another Git process is using this repository. Retry when it finishes"
            }
            Self::DivergentBranches => {
                "Your branch and its upstream have both moved. Choose how to combine them"
            }
            Self::PushRejected => {
                "The remote has commits this branch doesn't. Pull, then push again"
            }
            Self::Authentication => {
                "Git couldn't sign in to the remote. Run the command once in a terminal to sign in"
            }
            Self::RemoteUnreachable => {
                "The remote couldn't be reached. Check the network connection"
            }
            Self::NoUpstream => "This branch has no upstream yet. Push to publish it",
            Self::NoRemote => "This repository has no remote to use",
            Self::WouldOverwrite => {
                "Your local changes would be overwritten. Commit or discard them first"
            }
            Self::Conflicts => {
                "Git stopped on conflicts. Resolve them, stage the files, then continue"
            }
            Self::Identity => "Git doesn't know who you are. Set user.name and user.email",
            Self::NothingToCommit => "There is nothing staged to commit",
            Self::Signing => "The commit couldn't be signed",
            Self::HookRejected => "A Git hook rejected this operation. Check its output below",
            Self::CommitNoOutput => {
                "Git gave no output. Check the commit hooks or run the commit in a terminal"
            }
            Self::Busy | Self::Unknown => return None,
        })
    }
}

/// Match hook diagnostics, not a branch named "hook" in a push rejection.
fn hook_failure(output: &str) -> bool {
    output.lines().any(|line| {
        [
            "hook declined",
            "hook rejected",
            "hook refused",
            "hook aborted",
            "hook failed",
            "hook exited",
            "Not committing merge",
        ]
        .iter()
        .any(|phrase| line.contains(phrase))
            || (line.contains("hook")
                && ["failed to run ", "cannot exec ", "cannot run "]
                    .iter()
                    .any(|phrase| line.contains(phrase)))
    })
}

/// Classify a failed Git operation from its kind, command and output.
pub(crate) fn classify(error: &crate::Error) -> Failure {
    if error.kind == ErrorKind::Busy {
        return Failure::Busy;
    }
    if error.kind != ErrorKind::Failed {
        return Failure::Unknown;
    }
    let output = error.output.as_str();
    let has = |text: &str| output.contains(text);
    let any = |words: &[&str]| words.iter().any(|w| has(w));

    // A hook's missing interpreter or program is still a missing program.
    if any(&[": command not found", ": not found", "command not found:"])
        || (has("env:") && has("No such file or directory"))
        || (any(&["cannot exec ", "cannot run "]) && has("No such file or directory"))
    {
        return Failure::MissingProgram;
    }
    // Check hooks before generic patterns: hook output can look like a lock,
    // push rejection or network failure, which would offer a bad remedy.
    if hook_failure(output) {
        return Failure::HookRejected;
    }
    if has("pathspec") && has("did not match any files") {
        return Failure::PathspecChanged;
    }
    if has(".lock': File exists") {
        return Failure::IndexLocked;
    }
    if any(&["divergent branches", "Not possible to fast-forward"]) {
        return Failure::DivergentBranches;
    }
    if any(&["[rejected]", "fetch first", "non-fast-forward"]) {
        return Failure::PushRejected;
    }
    if any(&[
        "terminal prompts disabled",
        "Authentication failed",
        "could not read Username",
        "could not read Password",
        "Permission denied (",
        "Host key verification failed",
    ]) {
        return Failure::Authentication;
    }
    if any(&["Could not resolve host", "Could not resolve hostname"]) {
        return Failure::RemoteUnreachable;
    }
    if any(&["There is no tracking information", "no upstream"]) {
        return Failure::NoUpstream;
    }
    if any(&[
        "No configured push destination",
        "No remote repository specified",
        "does not appear to be a git repository",
    ]) {
        return Failure::NoRemote;
    }
    if has("would be overwritten") {
        return Failure::WouldOverwrite;
    }
    if any(&["Automatic merge failed", "CONFLICT (", "could not apply"]) {
        return Failure::Conflicts;
    }
    if any(&["Please tell me who you are", "empty ident name"]) {
        return Failure::Identity;
    }
    if any(&["nothing to commit", "nothing added to commit"]) {
        return Failure::NothingToCommit;
    }
    if any(&["gpg failed to sign", "failed to write commit object"]) {
        return Failure::Signing;
    }
    let commit = error.message.starts_with("git commit ");
    if commit && output.is_empty() {
        return Failure::CommitNoOutput;
    }
    if commit && !any(&["fatal:", "error:"]) {
        return Failure::HookRejected;
    }
    Failure::Unknown
}

/// A failed command's headline: what happened and what to do, for the
/// failures people meet. Git's own words stay in `output`.
pub(crate) fn explain(mut error: crate::Error) -> crate::Error {
    let Some(message) = classify(&error).message() else {
        return error;
    };
    error.message = format!("{}: {message}", error.message);
    error
}

/// What can simply be asked again: nothing naming a diff it was read from, or
/// discarding working changes.
#[cfg(feature = "workbench")]
fn repeatable(op: &crate::Operation) -> bool {
    use crate::Operation::*;
    matches!(
        op,
        Stage { .. }
            | Unstage { .. }
            | Commit { .. }
            | CreateBranch { .. }
            | SwitchBranch { .. }
            | Fetch
            | Pull
            | PullRebase
            | PullMerge
            | Push
    )
}

/// Next steps for a failed operation, from its classification.
#[cfg(feature = "workbench")]
pub(crate) fn remedies(
    operation: &crate::Operation,
    error: &crate::Error,
) -> Vec<(&'static str, crate::Operation)> {
    use crate::Operation;
    let remote = matches!(
        operation,
        Operation::Fetch
            | Operation::Pull
            | Operation::PullRebase
            | Operation::PullMerge
            | Operation::Push
    );
    match classify(error) {
        Failure::DivergentBranches
            if matches!(
                operation,
                Operation::Pull | Operation::PullRebase | Operation::PullMerge
            ) =>
        {
            let mut out = Vec::new();
            if !matches!(operation, Operation::PullRebase) {
                out.push(("Pull with rebase", Operation::PullRebase));
            }
            if !matches!(operation, Operation::PullMerge) {
                out.push(("Pull with merge", Operation::PullMerge));
            }
            out
        }
        Failure::PushRejected if *operation == Operation::Push => vec![("Pull", Operation::Pull)],
        Failure::IndexLocked if repeatable(operation) => vec![("Retry", operation.clone())],
        Failure::RemoteUnreachable if remote => vec![("Retry", operation.clone())],
        Failure::Busy if repeatable(operation) => vec![("Retry", operation.clone())],
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "workbench")]
    use crate::{CommitMode, Operation};
    use crate::{Error, ErrorKind};

    fn failed(output: &str) -> Error {
        Error {
            kind: ErrorKind::Failed,
            message: "git commit failed (exit status: 1)".into(),
            output: output.into(),
        }
    }

    #[test]
    fn explains_hooks_and_unknowns() {
        let remote = failed("! [remote rejected] main -> main (pre-receive hook declined)");
        assert_eq!(classify(&remote), Failure::HookRejected);
        assert!(explain(remote).message.contains("hook"));
        assert_eq!(
            classify(&failed("The pre-rebase hook refused to rebase.")),
            Failure::HookRejected
        );
        assert_eq!(
            classify(&failed("pre-commit hook failed")),
            Failure::HookRejected
        );
        let missing =
            failed("fatal: cannot exec '.git/hooks/pre-commit': No such file or directory");
        assert_eq!(classify(&missing), Failure::MissingProgram);
        assert!(explain(missing).message.contains("PATH"));
        assert!(
            explain(failed("Check the formatting"))
                .message
                .contains("hook")
        );
        // A push destination or branch named "hook" is still a push rejection.
        let rejected =
            failed("To /tmp/hook/remote.git\n ! [rejected] hook -> main (non-fast-forward)");
        assert_eq!(classify(&rejected), Failure::PushRejected);
        let unknown = failed("fatal: unexpected failure");
        assert_eq!(explain(unknown.clone()), unknown);
        let canceled = Error {
            kind: ErrorKind::Canceled,
            message: "git pull canceled".into(),
            output: "fatal: Unable to create '/repo/.git/index.lock': File exists.".into(),
        };
        assert_eq!(explain(canceled.clone()), canceled);
    }

    #[cfg(feature = "workbench")]
    #[test]
    fn offers_only_safe_remedies() {
        let divergent = failed("fatal: Need to specify how to reconcile divergent branches");
        assert_eq!(
            remedies(&Operation::Pull, &divergent),
            vec![
                ("Pull with rebase", Operation::PullRebase),
                ("Pull with merge", Operation::PullMerge)
            ]
        );
        assert_eq!(
            remedies(&Operation::PullRebase, &divergent),
            vec![("Pull with merge", Operation::PullMerge)]
        );
        let rejected = failed("! [rejected] main -> main (fetch first)");
        assert_eq!(
            remedies(&Operation::Push, &rejected),
            vec![("Pull", Operation::Pull)]
        );
        let hook = failed("! [remote rejected] main -> main (pre-receive hook declined)");
        assert!(remedies(&Operation::Push, &hook).is_empty());
        let locked = failed("fatal: Unable to create '/repo/.git/index.lock': File exists.");
        assert_eq!(
            remedies(&Operation::Stage { paths: vec![] }, &locked),
            vec![("Retry", Operation::Stage { paths: vec![] })]
        );
        assert!(
            remedies(
                &Operation::Discard {
                    path: "a".into(),
                    snapshot: "s".into()
                },
                &locked
            )
            .is_empty()
        );
        let commit = Operation::Commit {
            message: "m".into(),
            mode: CommitMode::Commit,
        };
        let host = failed("Could not resolve host: example.com");
        assert_eq!(
            remedies(&Operation::Fetch, &host),
            vec![("Retry", Operation::Fetch)]
        );
        assert!(remedies(&commit, &host).is_empty());
        let busy = Error::new(ErrorKind::Busy, "busy");
        assert_eq!(remedies(&commit, &busy), vec![("Retry", commit.clone())]);
    }
}
