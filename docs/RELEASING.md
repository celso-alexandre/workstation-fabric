# Releasing

`main` receives a commit only when the owner approves a release. Every push
to `main` runs the release workflow, which validates, builds and publishes.

## Steps

1. Finish the intended changes on `development`.
2. Bump `version` in the root `Cargo.toml` (`[workspace.package]`).
3. Move the `Unreleased` entries in [CHANGELOG.md](../CHANGELOG.md) under a
   new `## [X.Y.Z] - YYYY-MM-DD` heading.
4. Run `scripts/check.sh` and commit to `development`.
5. Review the release candidate and get the owner's explicit approval.
6. Promote with a fast-forward merge:

   ```bash
   git switch main && git merge --ff-only development && git push origin main
   ```

7. The `Release` workflow runs on that push:
   - checks that tag `vX.Y.Z` does not exist yet and that the changelog has a
     section for `X.Y.Z`;
   - runs format, clippy and tests on Linux, Windows and macOS;
   - builds release binaries for every target;
   - creates tag `vX.Y.Z` and the GitHub release with the artifacts and the
     changelog section as notes, only if every job passed.
8. Switch back with `git switch development`. If the release needed any
   change, make it on `development` and promote again.

If the workflow fails, nothing is published. Fix the problem on
`development`, bump the patch version if a tag was created, and promote
again. Never force-push `main`.

## Targets

| Target | Runner | Tests run |
|---|---|---|
| `x86_64-pc-windows-msvc` | `windows-latest` | yes |
| `aarch64-apple-darwin` | `macos-latest` | yes |
| `x86_64-apple-darwin` | `macos-latest`, cross-compiled | no |
| `x86_64-unknown-linux-gnu` | `ubuntu-latest` | yes |
| `aarch64-unknown-linux-gnu` | `ubuntu-24.04-arm` | yes |

Only `x86_64-apple-darwin` is cross-compiled; it is built but not executed
in CI. An Intel macOS runner (`macos-15-intel`) exists but bills at the
macOS rate, so it is not used.

## Cost and coverage trade-off

The workflow runs only on release promotion, never on `development`, feature
branches, pull requests, tags or schedules. This keeps GitHub Actions usage
to a few runs a month. The repository is private until its first release,
when the owner plans to make it public; GitHub's standard hosted runners are
free for public repositories, macOS included. While it is private, a Free
personal account has a monthly compute allowance billed per minute
(researched in December 2026: $12 included, Linux x64 $0.006/min, Linux arm64
$0.005/min, Windows $0.010/min, macOS $0.062/min). Check current terms before
relying on either.

The cost of this policy: a failure that only shows on macOS, Linux or ARM is
found at release time, not when it was introduced. Reduce that risk by
running `scripts/check.sh` on each available machine before a release. Do
not add CI triggers to `development` to compensate.

## Branch protection

GitHub rulesets and branch protection are not available for private
repositories on the Free plan (the API returns 403 and asks for GitHub Pro).
Protection of `main` is procedural until the account is upgraded: no direct
commits, no force-pushes, fast-forward promotion only. Enable a ruleset that
blocks force-pushes and deletion of `main` if the plan changes.

## Signing and notarization

Phase 1 artifacts are unsigned. Windows SmartScreen and macOS Gatekeeper will
warn on first launch. Code signing and notarization are planned for Phase 7.
