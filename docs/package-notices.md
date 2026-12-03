# Linux package notices audit

The published v0.1.11 x86-64 tarball, AArch64 tarball and x86-64 RPM all
passed their release checksum checks. All three shipped rex-ox's MIT licence
and no third-party notice file. The app embeds assets in its executable, so
listing the archive paths alone does not show everything it redistributes.
The initial audit compared v0.1.11 to a checkout with the same Cargo manifests,
lockfile, third-party asset bytes and vendored source trees.

New tarballs ship `share/doc/rex-ox/THIRD-PARTY-NOTICES.txt` beside the
README. The x86-64 RPM installs it under `/usr`, and the per-user installer
copies it under `$XDG_DATA_HOME`. The file lists the individual Cargo
versions, their declared terms, a key to the binary obligations, the asset
inventory, and the available texts and attributions. It is not a
redistribution clearance. No assets were removed or replaced.

| Package input | Licence and binary obligation | v0.1.11 disposition |
| --- | --- | --- |
| 8 launcher PNG sizes; the 256 px image is also embedded | One robot dinosaur illustration, introduced in #652. No source or explicit grant was found in the change. The repo's MIT licence is not proof the art can be sublicensed. | No artwork credit or licence. Blocker. |
| GPUI Kit app chrome: 149 unique SVGs | 137 match Lucide 1.43.0 byte for byte, 6 retained variants come from Lucide. Keep Lucide's ISC and Feather's MIT notices as applicable. The other 6 are noted below. | No notice for Lucide or Feather. |
| 11 embedded program marks | Copilot/Primer Octicons and Lobe Icons' Amp, Antigravity and Codex: MIT copyright and permission notice. Claude Code, Cursor Agent, Gemini CLI, OpenCode, Pi and Qwen Code: Simple Icons declares CC0 for its collection but records no licence for the drawings. The Aider placeholder is repository art (MIT). | No Octicons/Lobe notices. Six drawings lack a grant. Trademark clearance is separate from copyright. |
| 22 embedded Settings glyphs and 2 masks | 14 Fluent UI System Icons and 2 command glyphs redrawn after Fluent: Microsoft's MIT notice. Six glyphs drawn from scratch and both masks are repository art (MIT). | No Fluent notice; repo licence present. |
| Fonts | No embedded font files found. The RPM requires the separate Fedora `dejavu-sans-fonts` and `dejavu-sans-mono-fonts` packages (DejaVu/Bitstream Vera terms). Other selected fonts come from the system. The font in `crates/gui/tests/fixtures` and GPUI test fonts are not release inputs. | No bundled font or needed font notice. |
| GPUI | The two vendored crates, `gpui-pre-linux` and `gpui-pre-wgpu`, and the pinned `gpui-base` fork are modified Apache-2.0. Ship the licence and applicable upstream notices. Other GPUI crates are in the Cargo inventory. | No GPUI notices. |
| libghostty-vt 1.0.1 and Zig runtime | MIT for Ghostty, translate_c and Zig 0.17.1; MIT plus Unicode-3.0 for uucode; Apache-2.0 or BSD-3-Clause for Highway; Apache-2.0 or MIT for simdutf and Wuffs. Ship the terms and applicable attributions. Aro is build-only. Ghostty's source and dependency archives matched both SHA-256 pins in `GHOSTTY.lock`; the inventory comes from `deps/libghostty-vt-third-party.json`. | No native notices. |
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

| Input | Text shipped in `THIRD-PARTY-NOTICES.txt` or blocker |
| --- | --- |
| Program marks from `crates/gui/assets/marks/` | The MIT terms and attributions for `copilot.svg` (Primer Octicons) and `amp.svg`, `antigravity.svg`, and `codex.svg` (LobeHub) ship with their sources. The Aider placeholder is covered by the app's `LICENSE`. **Blocked:** Simple Icons' CC0-1.0 collection terms do not establish a grant for `claude-code.svg`, `cursor-agent.svg`, `gemini-cli.svg`, `opencode.svg`, `pi.svg`, or `qwen-code.svg`. |
| Chrome and Settings | GPUI Kit Assets 0.11.0's embedded Lucide 1.43.0 artwork and six retained Lucide variants carry `LICENSE-LUCIDE` (ISC and Feather MIT). Microsoft Fluent's MIT attribution ships for the 16 derived glyphs. The six original glyphs and two masks use the app's `LICENSE`. The six other Kit fallback drawings remain blocked below. |
| `packaging/linux/icons/hicolor/` | **Blocked:** A grant for the launcher illustration was not recorded in #652. The eight PNGs are sizes of the same illustration. The GUI also embeds the 256 px image. |
| Modified GPUI | `gpui-pre` and `gpui-pre-linux` use the published 0.3.14 sources plus the patches listed in `patches/README.md`. `gpui-pre-wgpu` 0.3.14 uses `6484ffb059a0dc81ff3e2d83bd48a0a09abae9f5` plus local patches; `gpui-base` 0.11.0 uses `87468a82a8df7794561b8f82e13e8b24c8711bfe`. The modification summary and Apache-2.0 terms ship. |
| Modified `vendor/accesskit_atspi_common` | Published 0.19.1 with disabled- and expanded-state backports. For `MIT OR Apache-2.0`, the package uses the standard Apache-2.0 text and preserves source attributions; the published crate does not include a root licence file. |
| uucode 0.2.0 | `LICENSE.md` points to two files that Zig's dependency archive omits. Both exact texts ship: `licenses/LICENSE_Bjoern_Hoehrmann` (MIT; attributed by `src/utf8.zig`) and `licenses/LICENSE_unicode` (Unicode-3.0; for the embedded tables from UCD 18.0.0). The notice retains the decoder attribution and the Unicode data's 2026 attribution. |
| KDE Blur protocol | `wayland-protocols-plasma` 0.3.12: the protocol XML notice, LGPL-2.1-or-later text and exact source archive URL ship. **Blocked:** whether the statically generated client bindings need a relinking mechanism or other steps remains unresolved. |

The RPM's `License:` tag combines the documented payload terms with `AND`.
It uses MIT or Apache-2.0 where an upstream component offers a choice (for
example, Apache-2.0 for Highway, `ryu` and `self_cell`). It includes the
AppStream metadata's CC0-1.0 and KDE Blur's LGPL-2.1-or-later without changing AppStream's MIT
project designation. HarfBuzz code ported in HarfRust carries
MIT-Modern-Variant; the X.Org colour data carries MIT-open-group and MIT.
System libraries such as FreeType do not ship in the RPM. A static FreeType
build would need another licence review. The tag does not assign a licence
to undocumented artwork or resolve the Blur blocker. The Arch recipe still
repacks v0.1.11; do not carry its app-only tag forward without review.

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
cargo-deny 0.22.0 evaluated 782, including all three workspace crates. Of
those 782, `cbindgen`, `dwrote` and `webpki-root-certs` are checked but are
outside the Linux normal release graphs. `option-ext` and both
`webpki-roots` versions are in both Linux release inventories: keep the exact
Corresponding Source instructions for `option-ext` and ship the CDLA agreement
for the roots. The 110 lock-only packages were not checked. One of them,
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

## Artwork and mark permissions review

This part of #743 covers the Linux package artwork bound by the asset
digests in [`review.toml`](../packaging/linux/notices/review.toml). The
evidence comes from the repository's source records and introducing changes
and the cached `gpui-kit-assets` 0.11.0 crate at source revision
`e97fe438129c5e4ccab504f2e6fafd9a4e396bba` (`.cargo_vcs_info.json`). The
existing notices cover the recorded terms for Lucide, Feather, Fluent UI,
Primer Octicons and Lobe Icons. Thirteen drawings across 20 asset inputs
remain on hold because the reviewed records lack asset-level grants.

| Artwork held | Evidence and distribution | Decision needed |
| --- | --- | --- |
| Launcher illustration, eight PNGs under `packaging/linux/icons/hicolor/` | #652 identifies the illustration and sizes. The change record has no recorded creator, source or grant, and the PNGs contain only image and palette data. Both tarballs and the RPM include all eight sizes. The README displays the 256 px image and the GUI embeds it for About and the launcher badge. | Record the original work, its rights holder and terms covering redistribution of the illustration and resized copies in source and packages. Alternatively, replace the illustration with documented artwork and verify every copy. |
| `claude-code.svg`, `cursor-agent.svg`, `gemini-cli.svg`, `opencode.svg`, `pi.svg`, `qwen-code.svg` | [Program mark sources](../crates/gui/assets/marks/SOURCES.md) trace each path to the pinned Simple Icons collection and explain the conversion to a monochrome mask. The collection disclaimer leaves the six drawings' terms open. `marks.rs` embeds them in rex-gui. | For each drawing, document terms covering the exact source, conversion, tinting and redistribution, or use a generic glyph and remove the old drawing from the candidate source and embedded mark table. |
| `github.svg` from GPUI Kit | The pinned crate lists it in `default-icons.txt`. The crate's `README.md` describes Apache-2.0 for code and `LICENSE-LUCIDE` records ISC and Feather MIT for Lucide artwork. The retained GitHub drawing has no asset-specific grant in those records. | Establish both the drawing's terms and acceptable trademark use, or omit the drawing from the embedded fallback set. |
| `resize-corner.svg`, `window-close.svg`, `window-maximize.svg`, `window-minimize.svg`, `window-restore.svg` from GPUI Kit | All five appear in the same default list. The crate distinguishes retained artwork from Lucide and supplies no per-drawing provenance for these files. GPUI Component's title bar requests the four window-control paths. | Trace the exact drawings to terms that cover their distribution, or replace or omit them at the fallback source. Preserve working window controls if replacing the fallback set. |

`AppIcons` composes `RexIcons` with GPUI Kit's default assets. Removing an
entry from `RexIcons` alone leaves the default copy embedded. For any
replacement or omission, review the actual selected and default lists,
update their notice dispositions and digests, and check the rebuilt
packages and GUI payload for the old drawing. Also test the affected GUI
surfaces on X11 and Wayland.

Brand use remains open for the ten program logo drawings, the GitHub
fallback mark if retained, and the third-party program names. The program
marks identify detected programs in pane headers and tabs and also appear
in the Settings preview. The MIT notice for Copilot, Amp, Antigravity and
Codex records artwork terms. The Aider placeholder uses original artwork
and a third-party program name. For each use, record the applicable brand
policy or permission, the surfaces and any limits on modification, tinting
or use next to the app's identity.

Review use of Rex in two contexts. The README names Rex as the compatible
server and credits Superlogical with an explicit non-affiliation statement.
The desktop entry and RPM AppStream metadata also display `Rex` as the app
name, and the GUI uses `About Rex`. Decide whether those app-identity uses
are supported by the available terms, or use a distinct display name and
keep Rex in compatibility text. Record the decision for the intended source
and binary distributions. The app's MIT grant covers repository-owned work.
Keep the existing credits and non-affiliation statement in that review.

For each hold, record the rights holder, the exact source revision or asset
digest, and the grant and notice requirements for the intended distribution.
If the record remains incomplete, exclude or replace the affected artwork
or mark before redistribution. Apply those decisions when reviewing candidate
copies under the [release checklist](releasing.md#candidate-privacy-checklist).

## Other blockers and follow-ups

- The Apache-2.0 GPUI platform code calls the generated KDE Blur Wayland
  bindings. The XML declares LGPL-2.1-or-later; the Rust carrier crate declares
  MIT. Both published GUI ELFs retain the blur interface identifier. The
  package supplies the protocol notice, licence and source URL, but that does
  not resolve whether the generated, statically linked bindings require other
  LGPL steps (including a relinking mechanism).
- The separate anonymous build, history/privacy, and public repository review
  in #743 are outside this package audit.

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
