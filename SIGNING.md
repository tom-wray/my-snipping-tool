# Code signing

Release builds of Snip can be signed through [SignPath.io](https://signpath.io) using the free
certificate the [SignPath Foundation](https://signpath.org) provides to open-source projects.
Signed builds don't trigger the "Windows protected your PC" SmartScreen warning once they have
built up reputation, and they show "Tom Wray" (via SignPath Foundation) as the publisher.

Until the steps below are done, the build workflow skips signing and releases unsigned exes.

## One-time setup

1. **Apply** for the SignPath Foundation open-source programme at
   <https://signpath.org/apply>. The project meets the main requirements: an OSI-approved
   licence (MIT), public source, builds on GitHub-hosted runners from this repository, and
   the code signing policy below.
2. **Create the project in SignPath** once accepted:
   - Project slug: `snip`
   - Link the GitHub repository and add a *trusted build system* for GitHub.com.
   - Artifact configuration: a single PE file, `Snip.exe` (the uploaded artifact contains
     only that file).
   - Signing policy slug: `release-signing`, with Tom Wray as approver.
3. **Add to the GitHub repository** (Settings → Secrets and variables → Actions):
   - Secret `SIGNPATH_API_TOKEN`: an API token for a SignPath CI user that can submit to the
     project.
   - Variable `SIGNPATH_ORGANIZATION_ID`: the organisation ID shown in SignPath.

From then on, each new release is built, sent to SignPath, approved, and published with the
signed `Snip.exe` and its SHA-256 checksum. Builds that aren't releases stay unsigned.

## Code signing policy

Free code signing provided by [SignPath.io](https://about.signpath.io), certificate by
[SignPath Foundation](https://signpath.org).

- Committers and reviewers: [Tom Wray](https://github.com/tom-wray)
- Approvers: [Tom Wray](https://github.com/tom-wray)

Only builds made by this repository's GitHub Actions workflow from its own source are
submitted for signing. Every signing request is approved by hand.

### Privacy policy

This program will not transfer any information to other networked systems unless
specifically requested by the user or the person installing or operating it. The only network
access is checking this repository's GitHub releases for updates, which happens when the user
chooses *Check for updates* or has turned on the daily update check.
