use super::*;

impl Repository<'_> {
    pub(super) fn diff(&self, path: &str, side: DiffSide) -> Result<PreparedDiff> {
        let absolute = self.path(path)?;
        let status = self.entries()?;
        // Git can report a staged deletion and an untracked file at the same
        // path. The staged side is the deletion; the unstaged side is the new
        // untracked file.
        let untracked_entry = status
            .entries
            .iter()
            .find(|entry| entry.path == path && entry.index_status == '?');
        let tracked_entry = status
            .entries
            .iter()
            .find(|entry| entry.path == path && entry.index_status != '?');
        let entry = match side {
            DiffSide::Staged => tracked_entry.or(untracked_entry),
            DiffSide::Unstaged => untracked_entry.or(tracked_entry),
        };
        let untracked = side == DiffSide::Unstaged && entry.is_some_and(|e| e.index_status == '?');
        let conflicted = entry.is_some_and(|entry| entry.conflicted);
        // Only a staged rename has a different old path. A copy is an
        // addition, and an unstaged diff compares the index and working file
        // at the same path.
        let rename_from = match side {
            DiffSide::Staged
                if entry.is_some_and(|entry| !entry.conflicted && entry.index_status == 'R') =>
            {
                entry.and_then(|entry| entry.old_path.as_deref())
            }
            _ => None,
        };
        if let Some(old_path) = rename_from {
            self.path(old_path)?;
        }
        let metadata = match fs::symlink_metadata(&absolute) {
            Ok(metadata) => Some(metadata),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        let mut old_present = false;
        let mut new_present = false;
        let mut old_mode: Option<[u8; 6]> = None;
        let mut new_mode: Option<[u8; 6]> = None;
        let mut index_records = Vec::new();
        match side {
            DiffSide::Staged => {
                // HEAD side. Status tells us when a non-conflicted path is
                // newly added or copied, so HEAD cannot contain it. Otherwise
                // (including when there is no status row) inspect HEAD.
                let head_path = rename_from.unwrap_or(path);
                let head_absent = status.head.is_none()
                    || entry.is_some_and(|entry| {
                        !entry.conflicted && matches!(entry.index_status, 'A' | 'C' | '?')
                    });
                if !head_absent {
                    let entries = self
                        .checked(&["ls-tree", "-z", "HEAD", "--", head_path], None)?
                        .stdout;
                    old_mode = tree_mode(&entries);
                    old_present = old_mode.is_some();
                }
                // Index side. A deletion or untracked-only row has no index
                // entry; a conflict has no stage 0.
                let index_absent = entry.is_some_and(|entry| {
                    !entry.conflicted && matches!(entry.index_status, 'D' | '?')
                });
                if !index_absent {
                    let entries = self
                        .checked(&["ls-files", "--stage", "-z", "--", path], None)?
                        .stdout;
                    index_records = index_entries(&entries, path);
                    if !conflicted {
                        new_mode = stage_mode(&index_records, 0);
                        new_present = new_mode.is_some();
                    }
                }
            }
            DiffSide::Unstaged => {
                // Index side: stage 0, or stage 2 ("ours") for a conflict.
                let index_absent = entry.is_some_and(|entry| {
                    entry.index_status == '?' || (!entry.conflicted && entry.index_status == 'D')
                });
                if !index_absent {
                    let entries = self
                        .checked(&["ls-files", "--stage", "-z", "--", path], None)?
                        .stdout;
                    index_records = index_entries(&entries, path);
                    let stage = if conflicted { 2 } else { 0 };
                    old_mode = stage_mode(&index_records, stage);
                    old_present = old_mode.is_some();
                }
                // Working-file side. A staged deletion without an untracked
                // replacement has no working-file side to compare. A path
                // absent from status is only compared when the index tracks
                // it (a clean tracked file), never an ignored file.
                new_present = if let Some(entry) = entry {
                    untracked
                        || conflicted
                        || (entry.index_status != 'D' && entry.worktree_status != 'D')
                } else {
                    old_present && metadata.is_some()
                };
            }
        }
        let old_object = match side {
            DiffSide::Staged => format!("HEAD:{}", rename_from.unwrap_or(path)),
            DiffSide::Unstaged if conflicted => format!(":2:{path}"),
            DiffSide::Unstaged => format!(":{path}"),
        };
        let old_gitlink = old_present && old_mode == Some(*b"160000");
        let new_gitlink = new_present
            && match side {
                DiffSide::Staged => new_mode == Some(*b"160000"),
                DiffSide::Unstaged => old_gitlink && metadata.as_ref().is_some_and(|m| m.is_dir()),
            };
        let index_symlink = index_records.iter().any(|record| record.mode == *b"120000");
        let index_gitlink = index_records.iter().any(|record| record.mode == *b"160000");
        if metadata.as_ref().is_some_and(|m| m.is_dir())
            && !(old_gitlink || new_gitlink || index_gitlink)
            && entry.is_none_or(|entry| entry.index_status == '?')
        {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "Git diff supports files and symbolic links",
            ));
        }
        let old_bytes = if old_gitlink {
            self.object_reference(&old_object, old_present)?
        } else {
            self.blob(&old_object, old_present)?
        };
        let new_bytes = match side {
            DiffSide::Staged => {
                if new_gitlink {
                    self.object_reference(&format!(":{path}"), new_present)?
                } else {
                    self.blob(&format!(":{path}"), new_present)?
                }
            }
            DiffSide::Unstaged => {
                if !new_present {
                    Vec::new()
                } else if new_gitlink {
                    if metadata.as_ref().is_some_and(|m| m.is_dir())
                        && absolute.join(".git").exists()
                        && fs::canonicalize(&absolute)?.starts_with(&self.workspace)
                    {
                        let run = process::git(
                            &absolute,
                            &["rev-parse", "--verify", "HEAD"],
                            None,
                            self.canceled,
                        )?;
                        let run = run.checked()?;
                        format!("Subproject commit {}\n", text_line(&run.stdout)?).into_bytes()
                    } else {
                        self.object_reference(&format!(":{path}"), true)?
                    }
                } else {
                    read_entry(&absolute)?
                }
            }
        };
        let symlink = old_mode == Some(*b"120000")
            || new_mode == Some(*b"120000")
            || index_symlink
            || (side == DiffSide::Unstaged
                && new_present
                && metadata
                    .as_ref()
                    .is_some_and(|m| m.file_type().is_symlink()));
        let gitlink = old_gitlink || new_gitlink || index_gitlink;
        let mut patch = Vec::new();
        let (hunks, patches, header) = if old_present || new_present || conflicted {
            let mut args = vec![
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                "--full-index",
                "--binary",
                "--unified=0",
                "--src-prefix=a/",
                "--dst-prefix=b/",
                "--output-indicator-new=+",
                "--output-indicator-old=-",
                "--output-indicator-context= ",
            ];
            if side == DiffSide::Staged {
                args.push("--cached");
            }
            if untracked {
                args.extend(["--no-index", "--", "/dev/null", path]);
            } else {
                args.extend(["--", path]);
                if let Some(old) = rename_from {
                    args.push(old);
                }
            }
            let run = process::git_within(
                &self.root,
                &args,
                None,
                self.canceled,
                Capture::Data(process::MAX_PATCH_BYTES),
            )?;
            let expected = untracked
                && run.status.code() == Some(1)
                && (!run.stdout.is_empty() || run.stderr.is_empty());
            if !run.status.success() && !expected {
                return run.checked().map(|_| unreachable!());
            }
            patch = run.stdout;
            parse_patch(&patch)?
        } else {
            (Vec::new(), Vec::new(), Vec::new())
        };
        // `binary` is the presentation's non-text summary flag, including
        // symlinks and gitlinks: a text editor must never follow their targets.
        let binary = symlink
            || gitlink
            || old_bytes.contains(&0)
            || new_bytes.contains(&0)
            || patch.windows(16).any(|w| w == b"GIT binary patch");
        let regular = metadata.as_ref().is_some_and(|m| m.is_file());
        let can_apply_hunks = regular
            && (old_present || new_present)
            && !binary
            && !conflicted
            && !untracked
            && rename_from.is_none()
            && !patch.starts_with(b"diff --cc")
            && !patch.windows(14).any(|w| w == b"new file mode ")
            && !patch.windows(18).any(|w| w == b"deleted file mode ")
            && !patch.windows(9).any(|w| w == b"old mode ");
        let snapshot = fingerprint(&[path.as_bytes(), &patch, &old_bytes, &new_bytes]);
        Ok(PreparedDiff {
            diff: Diff {
                path: path.into(),
                old_path: rename_from.map(str::to_owned),
                side,
                snapshot,
                old_bytes,
                new_bytes,
                hunks,
                binary,
                can_apply_hunks,
            },
            patches,
            header,
        })
    }

    fn blob(&self, object: &str, present: bool) -> Result<Vec<u8>> {
        if !present {
            return Ok(Vec::new());
        }
        let run = self.run(&["cat-file", "blob", object], None)?;
        Ok(run.checked()?.stdout)
    }

    fn object_reference(&self, object: &str, present: bool) -> Result<Vec<u8>> {
        if !present {
            return Ok(Vec::new());
        }
        let run = self.run(&["rev-parse", "--verify", object], None)?;
        let run = run.checked()?;
        Ok(format!("Subproject commit {}\n", text_line(&run.stdout)?).into_bytes())
    }
}

struct IndexRecord {
    mode: [u8; 6],
    stage: u8,
}

fn index_entries(stdout: &[u8], path: &str) -> Vec<IndexRecord> {
    stdout
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty())
        .filter_map(|record| {
            let mut fields = record.splitn(3, |byte| *byte == b' ');
            let mode = fields.next()?;
            let _hash = fields.next()?;
            let rest = fields.next()?;
            let tab = rest.iter().position(|byte| *byte == b'\t')?;
            if &rest[tab + 1..] != path.as_bytes() {
                return None;
            }
            let stage = std::str::from_utf8(&rest[..tab]).ok()?.parse::<u8>().ok()?;
            let mode: [u8; 6] = mode.try_into().ok()?;
            let file_mode = mode == *b"100644"
                || mode == *b"100755"
                || mode == *b"120000"
                || mode == *b"160000";
            file_mode.then_some(IndexRecord { mode, stage })
        })
        .collect()
}

fn stage_mode(records: &[IndexRecord], stage: u8) -> Option<[u8; 6]> {
    records
        .iter()
        .find(|record| record.stage == stage)
        .map(|record| record.mode)
}

fn tree_mode(stdout: &[u8]) -> Option<[u8; 6]> {
    let record = stdout
        .split(|byte| *byte == 0)
        .find(|record| !record.is_empty())?;
    let mode: [u8; 6] = record.get(..6)?.try_into().ok()?;
    let file_mode =
        mode == *b"100644" || mode == *b"100755" || mode == *b"120000" || mode == *b"160000";
    file_mode.then_some(mode)
}
