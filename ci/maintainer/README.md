# Release controller template

Nothing in this directory runs in the contributor repository. Install the
`.github/` and `scripts/` trees here at the root of a separate private,
maintainer-only controller repository. Replace `example-release` and
`example-linux` in both package jobs and `.github/actionlint.yaml` with the
controller's own runner group and label. Keep those values only in the
controller repository. Review the trees there before enabling the workflow.
Do not install them in the public repo or the private archive. The controller
fetches the public source anonymously from its fixed repository;
it never runs a public workflow, takes a source URL as input, or restores a
public or historical cache.

## Settings to record at cutover

- Give the public repo **no** repository-level, organization or enterprise
  runner admission to the private lab. Disable sharing the controller's
  actions or workflows with other repositories. Keep the private archive
  out of the release runner group too. Do not copy caches or artifacts to
  either new repository.
- In the public repository, allow fork pull request workflows with approval
  required for all outside contributors. Use the read-only default workflow
  token, disallow Actions approving or creating PRs, and do not provide
  repository, organization or environment secrets to contributor workflows.
  Allow the pinned actions used by `ci.yml` and the hosted package preview.
- Protect public `main`: require review and the `checks` and `dependencies`
  jobs from GitHub Actions, and block unreviewed updates, force pushes and
  deletion. Restrict creation of `v*` tags to release maintainers and block
  tag updates and deletion. Keep required check names unique. This workflow
  does not run on `merge_group`; configure and qualify it separately before
  requiring a merge queue.
- Limit controller write and dispatch access to release maintainers. Protect
  its `main` and require review of workflow, local action and script changes.
  Create a runner group for release builds with public-repository access
  disabled, limited to this controller and the exact workflow
  `.github/workflows/maintainer-release.yml@refs/heads/main`. Use disposable
  Ubuntu 24.04 x86-64 guests carrying a label used only for release builds,
  with Docker, Git and no standing credentials. Configure `REX_R24_FIXTURE` as
  the absolute path to a separately approved preview.25 binary on the guest.
  Verify the fixture's digest at provisioning; do not use an installed
  server. Use a forge plan that supports the runner-group and environment
  controls. Do not substitute an in-workflow condition or shared runner label
  for runner admission.
- Create `release-build` and `release-draft` environments for controller
  `main` only. Require a second maintainer to approve, prevent self-review,
  and disable bypass. Set no secrets in `release-build`. For a source-only
  launch, leave `ENABLE_BINARY_DRAFTS` unset and do not provision a release
  credential. After binary qualification, only `release-draft` gets
  `PUBLIC_RELEASE_TOKEN`, an expiring credential scoped to Contents write
  in the public repo. Set `ENABLE_BINARY_DRAFTS=true` only at that point. No
  signing key belongs in the controller or on a builder.

No setting or runner registration is made by this template. The administrator
records the actual repository ID, runner group admission, workflow restriction,
fork approval and branch, tag and environment rules before accepting the cutover.

## Qualification on GitHub

1. Start with a checkout to which the public settings apply. Use a benign
   fork PR and a benign same-repo PR with code changes. Approve the fork
   workflow when prompted. Verify both required jobs finish on GitHub-hosted
   Ubuntu and expose no private credentials. Exercise a docs-only PR as well:
   its job summaries explain the skips and the required jobs still finish.
   Verify that pull requests, pushes and schedules do not start **Linux package
   preview**. Dispatch it manually on `main`, then on another branch with
   the same build inputs but a different commit. Verify that it runs on
   hosted Ubuntu, the second run restores the native dependency entry from
   `main`, and it builds and tests the branch's own package. A tag push runs
   only hosted checks.
2. Inspect the runner group's effective repository and selected workflow
   access, including any other groups the public repo can use. A PR can edit
   its YAML; the forge must deny access to private runners regardless of its
   YAML. Do not test denial by attempting to run contributor code on the lab.
3. With the draft toggle off, dispatch the controller on its protected
   `main` with the full SHA of a reviewed public `main` commit and no tag.
   Check the SHA in the hosted preflight before approving `release-build`.
   Verify runner assignment in the job details, then compare the approved SHA,
   source and controller commits, target, build attempt and digests in both
   builder and hosted verifier summaries. The verify job restores only the
   artifact ID and receipt digest supplied by the matching build in this run.
   Confirm the draft job did not run. Capture the job and policy evidence
   without exposing private runner or account details publicly.

The source-only launch does not enable the binary draft path. Later, the
controller accepts an optional existing `vX.Y.Z` tag only if it points to the
approved SHA, its version matches, and the tag's hosted CI passed. A separate
reviewer checks the handoffs before approving draft access. The draft job
verifies the same artifacts again without executing them and checks the tag
again. It queries the same hosted CI run and requires its current attempt to
be complete and successful before writing the draft. It does not publish or
change an existing draft.

From the contributor checkout, check the template with:

```sh
actionlint -config-file ci/maintainer/.github/actionlint.yaml \
  ci/maintainer/.github/workflows/maintainer-release.yml
python3 -I -B scripts/test-workflows.py
python3 -I -B scripts/test-maintainer-release.py
```

Also run `actionlint` from the controller root after copying the template so
it resolves the local build and verify actions there.
