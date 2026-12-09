# Linux package notices audit

The pre-launch v0.1.11 x86-64 tarball, AArch64 tarball and x86-64 RPM,
which were never published, all passed their release checksum checks. All
three shipped rex-ox's MIT licence and no third-party notice file. The app
embeds assets in its executable, so listing the archive paths alone does not
show everything it redistributes.
The initial audit compared v0.1.11 to a checkout with the same Cargo manifests,
lockfile, third-party asset bytes and vendored source trees.

If a release lists Linux packages, verify them before installing as in
[Installing a binary release](releasing.md#installing-a-binary-release).
The tarballs include `share/doc/rex-ox/THIRD-PARTY-NOTICES.txt` beside the
README. The x86-64 RPM installs it under `/usr`, and the per-user installer
exposes it under `$XDG_DATA_HOME`. The `.deb` carries the licence and
notice text in `/usr/share/doc/rex-ox/copyright`. The notices list Cargo
versions, their declared terms, a key to the binary obligations, the asset
inventory, and the available texts and attributions. They do not grant
redistribution clearance.

| Package input | Licence and binary obligation | v0.1.11 disposition |
| --- | --- | --- |
| 8 launcher PNG sizes; the 256 px image is also embedded | One robot dinosaur illustration. No source or explicit grant was found in the introducing change. The repo's MIT licence is not proof the art can be sublicensed. | No artwork credit or licence. Blocker. |
| GPUI Kit app chrome: 149 unique SVGs | 137 match Lucide 1.43.0 byte for byte, 6 retained variants come from Lucide. Keep Lucide's ISC and Feather's MIT notices as applicable. The other 6 are noted below. | No notice for Lucide or Feather. |
| 11 embedded program marks | Copilot/Primer Octicons and Lobe Icons' Amp, Antigravity and Codex: MIT copyright and permission notice. Claude Code, Cursor Agent, Gemini CLI, OpenCode, Pi and Qwen Code: Simple Icons declares CC0 for its collection but records no licence for the drawings. The Aider placeholder is repository art (MIT). | No Octicons/Lobe notices. Six drawings lack a grant. Trademark clearance is separate from copyright. |
| 22 embedded Settings glyphs and 2 masks | 14 Fluent UI System Icons and 2 command glyphs redrawn after Fluent: Microsoft's MIT notice. Six glyphs drawn from scratch and both masks are repository art (MIT). | No Fluent notice; repo licence present. |
| Fonts | No embedded font files found. The RPM requires the separate Fedora `dejavu-sans-fonts` and `dejavu-sans-mono-fonts` packages (DejaVu/Bitstream Vera terms). Other selected fonts come from the system. The font in `crates/gui/tests/fixtures` and GPUI test fonts are not release inputs. | No bundled font or needed font notice. |
| GPUI | The two vendored crates, `gpui-pre-linux` and `gpui-pre-wgpu`, and the pinned `gpui-base` fork are modified Apache-2.0. Ship the licence and applicable upstream notices. Other GPUI crates are in the Cargo inventory. | No GPUI notices. |
| `libghostty-vt` 1.0.1 and Zig runtime | MIT for Ghostty, translate_c and Zig 0.17.1; MIT plus Unicode-3.0 for uucode; Apache-2.0 or BSD-3-Clause for Highway; Apache-2.0 or MIT for simdutf and Wuffs. Ship the terms and applicable attributions. Aro is build-only. Ghostty's source and dependency archives matched both SHA-256 pins in `GHOSTTY.lock`; the inventory comes from `deps/libghostty-vt-third-party.json`. | No native notices. |
| Rust standard library and Cargo graph | Rust std is Apache-2.0 or MIT with subcomponent terms. 453 x86-64 or 450 AArch64 third-party Cargo versions in the normal build graph. Both counts include GPUI and the Ghostty bindings, not the native Ghostty dependencies. Use the generated inventory and obligation key for each version. | No Rust, crate or data notices. |
| Native code and data from Cargo crates | The inventory retains ring/BoringSSL/Fiat and other embedded notices, the CDLA agreement for the Mozilla root data, Wayland protocol notices and the FreeType Project Licence and zlib notice for the crate's static fallback. The inspected local x86-64 build used system FreeType, which is not copied into the package. | No component notices. |
| System components | No server, shared libraries, host commands, drivers or host font packages are copied into the archives. Direct ELF dependencies and libraries loaded at runtime are separate distributions. | No bundled files or corresponding notices. |

The Rust count comes from `cargo tree --edges normal,no-proc-macro` for both
release roots with the target set explicitly. `cargo metadata` supplies
licence declarations and paths; `cargo deny list --exclude-dev` provides a
second inventory that also includes build dependencies and procedural macros.
The local x86-64 release's Cargo artifact log contains all normal-graph
entries. Link-time elimination can remove portions of those entries. Build
scripts and macros are not linked as executables; known copied/generated
inputs such as Unicode data, Lucide SVGs and Wayland protocol bindings are
recorded separately. `option-ext` is MPL-2.0. Its exact unmodified crates.io
archive matched `Cargo.lock`; the generated file tells recipients where to get
its Corresponding Source.

## Dispositions for current packages

| Input | Current disposition and text shipped in `THIRD-PARTY-NOTICES.txt` |
| --- | --- |
| Program marks from `crates/gui/assets/marks/` | Two hundred and nine one-colour SVG masks. [Program mark sources](../crates/gui/assets/marks/SOURCES.md) ships with notice texts: Creative Commons terms for `git.svg`, `jq.svg`, `nvim.svg`, `rustc.svg`, `zig.svg`, `yarn.svg`, `php.svg`, `ruby.svg` and `perl.svg`; MIT for `copilot.svg` (Primer Octicons), `amp.svg`, `antigravity.svg`, `codex.svg` (LobeHub), `mise.svg`, `ollama.svg`, `task.svg`, `deno.svg`, `yazi.svg` and `zellij.svg`; BSD-3-Clause for `jupyterlab.svg`; ISC for `tmux.svg`; Apache-2.0 for `herdr.svg`, `maven.svg`, `btop.svg` and `tilt.svg`; CC BY-NC 4.0 with the project's brand usage terms for `llama-cpp.svg`. Trademark notices ship for Helm, Kubernetes, Prometheus, Argo, etcd, Flux, K3s, Podman and Cloud Native Buildpacks, and for Node.js, ESLint and Webpack. The app's `LICENSE` covers `aider.svg`, `lazygit.svg`, `k9s.svg`, `fzf.svg`, `vim.svg` and `emacs.svg`. Mask rows record Apache-2.0, MIT, CC0-1.0, CC BY 4.0, CC BY-SA 4.0, CC BY-NC-SA 4.0 and FSL-1.1-MIT terms. Of the 209 rows, 84 carry no policy label, 84 record `silent`, 36 `restricted` and 5 `permits`; the silent and restricted files are retained without a grant, and each row states any minimum size, attribution or no-modification term. Fifty-one drawings record no artwork licence, including the Python drawing from Simple Icons, and the rows record each gap per file, including Simple Icons icons whose CC0 package licence does not cover the drawing. |
| `crates/gui/assets/marks/colour/lua.svg` | One SVG carrier containing the unmodified official Lua logo PNG from the Lua 5.4.8 release. [Lua.org's logo terms](https://www.lua.org/images/) allow copying and redistribution, including commercial use, subject to their conditions. Copyright © 1998 Lua.org. Graphic design by Alexandre Nakonechnyj. The terms and source hashes ship in [Program mark sources](../crates/gui/assets/marks/SOURCES.md#notices). |
| Official colour program marks from `crates/gui/assets/marks/colour/` | Ninety unmodified upstream SVGs ship alongside the retained masks and the Lua logo. [Program mark sources](../crates/gui/assets/marks/SOURCES.md#official-colour-svgs) records the pinned sources, retrieval dates, hashes, attributions, policy labels, and licence and trademark notices. Of the 91 rows, 22 record policy `silent`, 33 `restricted` and 4 `permits`; the other 31 carry a source policy link or `None recorded`, and Lua's row records the logo terms. Silent and restricted files are retained without a grant. The four files recorded under CC BY-NC-SA 4.0 (`julia.svg`, `vite.svg`, `vitest.svg` and `vite-plus.svg`) ship unmodified with that licence and its notice, by maintainer decision. The record points to the exact Corresponding Source for the MPL-2.0 Helix and Syncthing SVGs. |
| Chrome and Settings | The GPUI Kit Assets 0.13.0 inventory contains 154 unique SVGs. It includes 142 exact Lucide 1.43.0 files and six retained Lucide variants, covered by `LICENSE-LUCIDE` (ISC and Feather MIT). The seven shell command icons are among the exact files. Microsoft Fluent's MIT attribution ships for the 16 derived glyphs. The six original glyphs and two masks use the app's `LICENSE`. The six other Kit fallback drawings are retained as recorded below. |
| `packaging/linux/icons/hicolor/` | Retained by project decision: the introducing change did not record a grant for the launcher illustration. The eight PNGs are sizes of the same illustration. The GUI also embeds the 256 px image. |
| Modified GPUI | `gpui-pre`, `gpui-pre-linux` and `gpui-pre-wgpu` use the published 0.3.16 sources plus the patches listed in `patches/README.md`; `gpui-base` 0.13.0 uses `eb5a3837a37a3048e930acffaad9cd718a45c391`. The modification summary and Apache-2.0 terms ship. |
| Modified `vendor/accesskit_atspi_common` | Published 0.21.2 with an expanded-state change. The package and source ship the Apache-2.0 option and the Chromium BSD-3-Clause notice from the pinned AccessKit source. |
| uucode 0.2.0 | `LICENSE.md` points to two files that Zig's dependency archive omits. Both exact texts ship: `licenses/LICENSE_Bjoern_Hoehrmann` (MIT; attributed by `src/utf8.zig`) and `licenses/LICENSE_unicode` (Unicode-3.0; for the embedded tables from UCD 18.0.0). The notice retains the decoder attribution and the Unicode data's 2026 attribution. |

The vendored [GPUI text-wrapping example](../vendor/gpui-pre/examples/text_wrapper.rs)
ships in source archives, not in the Linux packages. The replacement English
prose is original rex-ox work under the root [MIT licence](../LICENSE). The
retained GPUI example source uses [Apache-2.0](../vendor/gpui-pre/LICENSE-APACHE).

Current packages ship the root licences for `aws-lc-rs` and `aws-lc-sys`,
plus the bundled AWS-LC and Fiat Crypto licence files. The Jitter Entropy
notice retains the BSD-3-Clause text and source attributions from the exact
`aws-lc-sys` archive. `ring` remains a build dependency through the
`ghostty-vt-sys` downloader and is absent from both Linux release
inventories. MIT-0 is an alternative in AWS-LC's upstream terms; the RPM
uses the Apache-2.0 option.

Current packages omit the KDE Blur fallback and its generated bindings.
The normal Linux release graphs no longer include
`wayland-protocols-plasma`. This does not change the terms for older binaries
that contain the bindings.

The RPM's `License:` tag joins terms with `AND`.
It uses MIT or Apache-2.0 where an upstream component offers a choice (for
example, Apache-2.0 for Highway, `ryu` and `self_cell`). It includes the
AppStream metadata's CC0-1.0 without changing AppStream's MIT project
designation. HarfBuzz code ported in HarfRust carries MIT-Modern-Variant;
the X.Org color data carries MIT-open-group and MIT. System libraries such
as FreeType do not ship in the RPM. A static FreeType build would need
another licence review. The tag includes `CC-BY-3.0`, `CC-BY-4.0`,
`CC-BY-SA-2.5` and `CC-BY-SA-4.0` for the official colour logos,
`CC-BY-NC-SA-4.0` for the Julia, Vite, Vitest and Vite+ masks and colour
files, and `FSL-1.1-MIT` for the Crush mask and colour file.
`THIRD-PARTY-NOTICES.txt` carries the detailed artwork terms, including the
Lua logo terms and terms specific to the retained masks. The tag does not
assign a licence to undocumented artwork. The local Arch recipe needs a
licence review when you repin it.

For the terms carried directly in a clone or Git archive, including
source-only files, see [Source licence and credits](source-licences.md).

## Cargo license policy

CI runs `cargo deny --locked check advisories bans licenses sources` with the
pinned cargo-deny version. The licence allowlist and exact-version exceptions
live in `deny.toml`. An SPDX `OR` needs one acceptable branch: `self_cell` and
`ryu` can use Apache-2.0, and `Unlicense OR MIT` can use MIT. Cargo's legacy
`/` also means alternatives, not `AND`. An SPDX `AND` needs every branch:
`ring` needs ISC and Apache-2.0. A `WITH` exception is part of a licence term,
not a licence to allow on its own. The check fails if cargo-deny cannot
establish an acceptable licence.

The check covers the resolved workspace with default features, no target
filter, and build and workspace dev dependencies included. It does not cover
all of `Cargo.lock` or tell you what ships in a Linux package. In the initial
review, `cargo metadata --locked --format-version 1` listed 892 packages;
cargo-deny 0.22.0 evaluated 769, including all three workspace crates. Of
those 769, `cbindgen`, `dwrote` and `webpki-root-certs` are checked but are
outside the Linux normal release graphs. `option-ext` and both `webpki-roots`
versions are in both Linux release inventories: keep the exact Corresponding
Source instructions for `option-ext` and ship the CDLA agreement for the
roots. `xxhash-rust` (BSL-1.0) enters both inventories through `notify`; ship
its licence text. The 123 lock-only packages were not checked. One of them,
`libfuzzer-sys 0.4.13`, requires NCSA in addition to MIT or Apache-2.0. It is
not in either Linux release inventory. Review it if it enters the checked
graph rather than allowing NCSA across the workspace.

When `Cargo.lock` changes, compare `cargo metadata --locked --format-version 1`
with `cargo deny --locked list --format json --layout crate` using the CI
version of cargo-deny and the same graph options as CI. Record the counts
and the packages present only in metadata in the change review. Check the
terms of any upgraded exception before changing its pin. Compare against the
Linux inventories separately before claiming a crate ships.

A passing check does not meet redistribution obligations. It checks Cargo
licence declarations and recognized licence texts, not the rights to embed
artwork, third-party XML or native inputs built with Zig. The package notices
still need the applicable texts, attributions and source instructions. The
notice generator's licence vocabulary is not the Cargo allowlist.

## Retained artwork and mark use

The project retains the current launcher illustration, 209 program masks,
91 colour files and GPUI Kit defaults in the source and in packages built
from it. This decision does not establish asset-level grants or blanket
permission. The evidence below comes from the repository's source records and
introducing changes and the cached `gpui-kit-assets` 0.13.0 crate at source
revision `24bbe05a8345e463355792e6d070f2269aec2e7a` (`.cargo_vcs_info.json`).
Asset digests are bound in the reviewed
[`review.toml`](../packaging/linux/notices/review.toml).
Existing notices cover the recorded terms for Lucide, Feather, Fluent UI,
Primer Octicons, Lobe Icons and herdr, and the program-mark notices recorded
in [Program mark sources](../crates/gui/assets/marks/SOURCES.md).

| Retained artwork | Evidence and distribution |
| --- | --- |
| Launcher illustration, eight PNGs under `packaging/linux/icons/hicolor/` | Retained by project decision. The introducing change identifies the illustration and sizes. The change record has no recorded creator, source or grant, and the PNGs contain only image and palette data. Both tarballs and the RPM include all eight sizes of the same illustration. The README displays the 256 px image and the GUI embeds it for About and the launcher badge. |
| Two hundred and nine program masks and ninety-one colour files under `crates/gui/assets/marks/` | Retained by project decision. [Program mark sources](../crates/gui/assets/marks/SOURCES.md) record each file's source, pinned hash, policy label, terms and notice. Mask rows: 84 carry no policy label, 84 record `silent`, 36 `restricted` and 5 `permits`. Colour rows: 22 record `silent`, 33 `restricted` and 4 `permits`, 31 carry a source policy link or `None recorded`, and Lua's row records the logo terms. A `silent` row means no separate policy was found and a `restricted` row quotes the term that limits use; those files are retained without a grant. Twenty-six of the unlabelled masks carry a recorded artwork licence (Creative Commons, MIT, BSD, ISC, Apache-2.0 and CC BY-NC terms), six are original to this repository, and `flux.svg` records trademark terms only; the other 51 record no artwork licence, including the Python drawing and the six Simple Icons drawings retained earlier: `claude-code.svg`, `cursor-agent.svg`, `gemini-cli.svg`, `opencode.svg`, `pi.svg` and `qwen-code.svg`. `marks.rs` embeds all 209 masks and 91 colour files. |
| `github.svg` from GPUI Kit | Retained by project decision. The pinned crate lists it in `default-icons.txt`. Its `README.md` describes Apache-2.0 for code and `LICENSE-LUCIDE` records ISC and Feather MIT for Lucide artwork. The GitHub drawing has no asset-specific grant in those records. |
| `resize-corner.svg`, `window-close.svg`, `window-maximize.svg`, `window-minimize.svg`, `window-restore.svg` from GPUI Kit | Retained by project decision. All five appear in the same default list. The crate distinguishes retained artwork from Lucide and supplies no per-drawing provenance for these files. GPUI Component's title bar requests the four window-control paths. |

The program names and marks are used for nominative identification of
third-party programs in pane headers and tabs, the Settings preview and
onboarding. This use does not imply endorsement, and neither nominative use
nor a collection licence is a new copyright grant for a drawing.

`AppIcons` composes `RexIcons` with GPUI Kit's default assets. Removing an
entry from `RexIcons` alone leaves the default copy embedded. Review the
selected and default lists, notice dispositions and digests if artwork changes,
and check the rebuilt packages and GUI payload. Test affected GUI surfaces on
X11 and Wayland.

The desktop entry, AppStream metadata and GUI name the app **Rex Ox**.
**About Rex Ox** and the AppStream description identify it as an unofficial
client for Rex, and the README includes a non-affiliation statement. Naming
the app **Rex Ox** does not clear any artwork or marks for redistribution.
The app's MIT grant covers repository-owned work, not undocumented
third-party artwork. Carry these limits into candidate copies under the
[release checklist](releasing.md#candidate-privacy-checklist).

## Other blockers and follow-ups

- Anonymous builds, history and privacy review, and public repository setup
  are outside this package audit.

## Refreshing the packaging inputs

The generator needs the active Rust toolchain's `rust-docs` component; this
supplies the standard library's copyright inventory and standard texts.
`review.toml` binds the names and bytes of the marks and glyphs and their
source records, masks, launcher PNGs, selected and default Kit icons, notice
snapshots, and modified crates. A change to any of these groups requires a
review of its disposition before updating the digest. Review the effective
RPM terms again if the inputs or linking change.

To inspect either graph without building archives:

```sh
python3 -I -B scripts/generate-linux-notices.py x86_64-unknown-linux-gnu
python3 -I -B scripts/generate-linux-notices.py aarch64-unknown-linux-gnu
```

When a reviewed native or asset pin changes, update `review.toml` along with
the noticed files and this audit. For native texts, verify both archives
against the new `GHOSTTY.lock`, then use the linked entries in the checked
Ghostty manifest and the pinned Zig distribution's `LICENSE`. The uucode
subtexts come from [the dependency commit's `licenses/` directory](https://github.com/jacobsandlund/uucode/tree/1fb73433bba5d93366c57f23ff2e9d7939746500/licenses).
`LICENSE.md` and `src/utf8.zig` at that commit match the cached Zig archive
byte for byte. The UCD 18.0.0 data files in that archive credit Unicode in
2026; the separate licence file carries the upstream 1991–2025 notice.
The HarfBuzz
`COPYING` snapshot is from the Fedora 44 HarfBuzz 14.1.0 package. The HarfRust,
Rust I18n Support, Taffy and XIM texts are from each exact crate's
`.cargo_vcs_info.json` commit; both XIM commits have identical text. The
SeaHash notice uses Debian's copyright record for the same upstream version.
Other crates without primary licence files use the standard text for their
declared permissive terms and any copyright attributions in their archives.
