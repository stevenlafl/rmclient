# Releasing (maintainers)

## Cutting a release
1. Set the new version in Cargo.toml and build once so Cargo.lock follows.
2. Optionally add a `## <version>` section to CHANGELOG.md at the repo root; it becomes the
   release notes.
3. Commit, tag `v<version>` (it must match Cargo.toml's version, or the workflow stops) and push
   the tag.
4. .github/workflows/release.yml builds rmclient for Linux, Windows and macOS, each on x64 and
   arm64 on its own native runner, packs each build (scripts/package.sh), starts every package
   from its packed layout as a check, writes the appcast (scripts/appcast.sh) and creates a
   draft GitHub release with the packages and appcast.xml. A tag containing `-pre` or `-rc`
   makes a prerelease.
5. Check the draft, edit its notes if needed, and publish it from the Releases page. Until it is
   published the updater does not see it, since releases/latest/download/ serves only published
   releases.

The builds are unsigned: no code signing or notarization. The update feed baked into each build
is `https://github.com/<repo>/releases/latest/download/appcast.xml`, taken from the repo the
workflow runs in, so the updater works only while that repo is public.

Running the release workflow by hand (workflow_dispatch) does everything but publish: the
packages, appcast and notes are kept as the run's `release` artifact, for the version in
Cargo.toml.

## Release notes
`scripts/release-notes.sh <version> <out>` writes them, used as the release body and as each
appcast item's description (what Help > Check for updates shows under "Release notes:"). In
order of preference:

1. the `## <version>` section of CHANGELOG.md at the repo root;
2. the subjects of the commits since the previous v* tag, the newest 40 at most;
3. with no previous tag, a one-line first-release note.

## Building a release locally

    scripts/release.sh <version> <owner/repo> <notes file> <out dir>

builds this machine's package (scripts/build-release.sh, then scripts/package.sh) and an
appcast for it, the same way the workflow does. Packaging on Windows needs NSIS (makensis) for
the installer.

## CI
.github/workflows/ci.yml builds and tests on every push to main and every pull request (Linux
only; a run started by hand adds Windows and macOS). Commits that touch only docs or markdown
run nothing. Its e2e job checks out the private cloud test bench repo, which needs the
CLOUD_DEPLOY_KEY secret on this repo: the private half of a read-only deploy key on that repo.
