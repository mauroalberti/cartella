# Releasing Cartella

GitLab (`gitlab.com/mauroalberti/cartella`) is the main repository. GitHub is a mirror:
GitLab pushes branches **and tags** to it, and each side builds its own release.

## One-time setup

### GitLab
Nothing to configure: `.gitlab-ci.yml` uploads the binaries to the project's
*Package registry* with the pipeline's own token and creates the release.

### GitHub mirror
1. On GitHub create an **empty** public repository `cartella` (no README, no license).
2. On GitHub create a *fine-grained personal access token* limited to that repository,
   with **Contents: Read and write** (and *Workflows: Read and write*, needed to push
   `.github/workflows`). Give it an expiry date and note it down.
3. On GitLab: *Settings › Repository › Mirroring repositories*
   - Git repository URL: `https://github.com/<github-user>/cartella.git`
   - Mirror direction: **Push**
   - Authentication: *Username and Password* — username = GitHub user, password = the token
   - tick *Keep divergent refs* off, *Mirror only protected branches* off
   - **Mirror repository**, then *Update now* to test.
4. On GitHub, *Settings › Actions › General*: allow actions; *Workflow permissions*:
   "Read and write permissions" (the release job attaches files).

When the token expires, create a new one and update the password of the mirror.

## Each release

1. Make sure `main` is green on GitLab (*Build › Pipelines*).
2. Update the version in `Cargo.toml` and run `cargo build` once (updates `Cargo.lock`).
3. Add the section `## [X.Y.Z] — YYYY-MM-DD` at the top of `CHANGELOG.md`
   (its text becomes the release notes).
4. Commit, tag and push:

   ```bash
   git commit -am "Release vX.Y.Z"
   git tag -a vX.Y.Z -m "Cartella X.Y.Z"
   git push origin main
   git push origin vX.Y.Z
   ```

5. GitLab: the tag pipeline builds Windows and Linux, uploads them and creates the
   release (*Deploy › Releases*). GitHub: the mirror delivers the tag, the workflow builds
   and publishes the release there too (*Releases* on the repository page).

A tag can be removed (`git tag -d vX.Y.Z; git push origin :refs/tags/vX.Y.Z`), but delete
the releases and the package files on both sites first.

## Files of a release

| File | Content |
|---|---|
| `cartella-vX.Y.Z-windows-x86_64.zip` | `cartella.exe`, README, LICENSE, CHANGELOG |
| `cartella-vX.Y.Z-linux-x86_64.tar.gz` | `cartella`, `cartella.sh` (conda-safe launcher), docs |
| `SHA256SUMS.txt` | checksums |

The GitLab Windows build is cross-compiled with MinGW; the GitHub one is a native MSVC
build. Both link the C runtime statically and need no DLLs.
