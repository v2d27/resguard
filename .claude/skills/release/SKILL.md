---
name: release
description: Commit finished work on Resguard, open a pull request, merge it into main and publish a release. Use when a requested change is finished and all checks passed; the owner has approved this for every round.
---

Stop and report when a step fails. Never skip a check.

1. **Check.** `cargo test --locked` passes. For changes that can be seen: `tools/make-screenshots.sh`, look at the
   pictures, both themes. For behaviour: a script for `tools/test-session.sh`.
2. **Read the diff.** No employer, customer, work address or data of this computer. `README.md` and `docs/` match the change.
3. **Commit** on a branch, as v2d27 (set by Git), without a Claude line. Subject: what the user gets, in plain English.
4. **Pull request.** `git push -u origin <branch>`, then `gh pr create`. Wait for the checks: `gh pr checks --watch`.
5. **Merge by fast-forward**, never with `gh pr merge` or the button on GitHub, because those write the private email
   address of the account into the commit:
   `git checkout main && git merge --ff-only <branch> && git push origin main`. Then delete the branch, here and on GitHub.
6. **Release.** `tools/release.sh`, then `gh run watch`. When a dependency changed, first let the run on `main` finish:
   it fills the cache that the release uses.
7. **Verify.** `gh release view` shows three files: `install.sh`, the package and its checksum.
8. **Install** on this computer:
   `curl -fsSL https://github.com/v2d27/resguard/releases/latest/download/install.sh | bash`, then check
   `resguard --version`, `systemctl --user is-active resguard`, and that `~/.config/resguard/config.toml` is still right.
9. **Report** the version, what changed and what was not tested.
