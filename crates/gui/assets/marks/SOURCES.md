# Program marks

rex-gui shows these marks for programs it recognises in a pane. Mask files
are named by `Program::key` in `rex_core::program`. Full-colour artwork uses
the same key under `colour/`. Lua has no mask.

Each logo is its owner's trademark. rex-gui shows it only to say which program
is running in a pane, and implies no endorsement. Every mark can be dropped or
swapped by changing this directory and `crates/gui/src/marks.rs`.

Helm is a registered trademark of The Linux Foundation.
Kubernetes is a registered trademark of The Linux Foundation.
Prometheus is a registered trademark of The Linux Foundation.
Argo® is a trademark of The Linux Foundation.
etcd is a trademark of The Linux Foundation.
Flux™ is a trademark of The Linux Foundation.
K3s is a trademark of The Linux Foundation.
Podman is a trademark of The Linux Foundation.
Cloud Native Buildpacks is a trademark of The Linux Foundation.
See [The Linux Foundation Trademark Usage Policy](https://www.linuxfoundation.org/legal/trademark-usage).
No endorsement is implied.

Node.js® is a registered trademark of the OpenJS Foundation.
ESLint® is a registered trademark of the OpenJS Foundation.
Webpack® is a registered trademark of the OpenJS Foundation.
The [OpenJS Foundation trademark list](https://trademark-list.openjsf.org/)
records those three word marks as registered in the United States and other
countries.

The [OpenJS Foundation Trademark Policy](https://trademark-policy.openjsf.org/)
requires a trademark notice at a mark's most prominent or first appearance,
and asks that the notice not be changed: “A trademark notice must be used on
the most prominent and/or first appearance of each mark of the OpenJS
Foundation, and a trademark notice should not be changed.” The Node.js,
webpack and ESLint project sites carry this notice: “The OpenJS Foundation
has registered trademarks and uses trademarks. For a list of trademarks of
the OpenJS Foundation, please see our Trademark Policy and Trademark List.
Trademarks and logos not indicated on the list of OpenJS Foundation
trademarks are trademarks™ or registered® trademarks of their respective
holders. Use of them does not imply any affiliation with or endorsement by
them.”

## Files

Each mask is one `<svg viewBox="0 0 24 24">` holding only black `<path>`
elements (GPUI draws the SVG as a one-colour mask). Mask conversion removes
metadata and keeps the path fill rule. The first twelve marks retain their
source path data except `herdr.svg`. The 60-mark batch and the PHP, Ruby,
Deno and Perl masks bake the source transforms, fit the drawing to the 24 × 24
square and round coordinates to three decimals. The Python mask retains the
pinned drawing's path data. The seven terminal tool and editor masks are
original drawings for rex-gui, two of them redrawn from upstream logos. The
remaining masks fit each reviewed upstream drawing to the same square. The
table records details for each source.

| File | Program | Source | Licence |
| --- | --- | --- | --- |
| `claude-code.svg` | Claude Code | Simple Icons `claude` ([icons/claude.svg][si]), drawn from https://claude.ai | Simple Icons, CC0-1.0; no licence recorded for the icon itself |
| `pi.svg` | Pi | Simple Icons `pi` ([icons/pi.svg][si]), drawn from https://pi.dev/favicon.svg | Simple Icons, CC0-1.0; no licence recorded for the icon itself |
| `opencode.svg` | OpenCode | Simple Icons `opencode` ([icons/opencode.svg][si]), drawn from OpenCode's `packages/identity/mark.svg` | Simple Icons, CC0-1.0; no licence recorded for the icon itself |
| `gemini-cli.svg` | Gemini CLI | Simple Icons `googlegemini` ([icons/googlegemini.svg][si]), drawn from https://gemini.google.com | Simple Icons, CC0-1.0; no licence recorded for the icon itself |
| `cursor-agent.svg` | Cursor Agent | Simple Icons `cursor` ([icons/cursor.svg][si]), drawn from https://cursor.com/brand | Simple Icons, CC0-1.0; no licence recorded for the icon itself |
| `qwen-code.svg` | Qwen Code | Simple Icons `qwen` ([icons/qwen.svg][si]), drawn from https://qwen.ai | Simple Icons, CC0-1.0; no licence recorded for the icon itself |
| `copilot.svg` | GitHub Copilot CLI | Simple Icons `githubcopilot` ([icons/githubcopilot.svg][si]), from Primer Octicons `copilot-24` | MIT, as Simple Icons records it; notice below |
| `codex.svg` | Codex | Lobe Icons `codex` ([packages/static-svg/icons/codex.svg][lobe]) | MIT; notice below |
| `amp.svg` | Amp | Lobe Icons `amp` ([packages/static-svg/icons/amp.svg][lobe]) | MIT; notice below |
| `antigravity.svg` | Antigravity | Lobe Icons `antigravity` ([packages/static-svg/icons/antigravity.svg][lobe]) | MIT; notice below |
| `aider.svg` | Aider | Drawn for rex-gui: a geometric lowercase "a", a ring and a stem. Not Aider's logo, which no source here licenses. | Original to this repository, under its terms |
| `herdr.svg` | herdr | herdr [`assets/logo.svg`][herdr]. Removed the background, applied the source transform to the path data, and scaled and positioned the shape to fill the 24 × 24 square. | Apache-2.0; licence below |
| `uv.svg` | uv | [official SVG](https://raw.githubusercontent.com/astral-sh/docs/6ec88a0165249c42bc5b27b377df80884f2c62ca/site/uv/assets/logo-letter.svg) | no licence recorded |
| `ffmpeg.svg` | FFmpeg | Simple Icons `ffmpeg` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/ffmpeg.svg), package [16.40.0][si16]), drawn from https://commons.wikimedia.org/wiki/File:FFmpeg_Logo_new.svg | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself |
| `git.svg` | Git | [official SVG](https://raw.githubusercontent.com/git/git-scm.com/d17095c184ea53041839e71e579857ef502018b4/static/images/logos/downloads/Git-Icon-Black.svg) | Creative Commons Attribution 3.0 Unported License; notice below |
| `cmake.svg` | CMake | Simple Icons `cmake` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/cmake.svg), package [16.40.0][si16]), drawn from https://www.kitware.com/platforms/ | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself |
| `go.svg` | Go | [official SVG](https://go.dev/assets/go-logos-v1.0.zip#Go-Logo/SVG/Go-Logo_Black.svg), with its `<style>` element dropped | no licence recorded |
| `mise.svg` | mise | [official SVG](https://raw.githubusercontent.com/jdx/mise/c4cfbdcaa46d8e4fc82497a82919a6234ba0842e/docs/public/logo.svg) | MIT License; notice below |
| `jq.svg` | jq | [official artwork, converted](https://raw.githubusercontent.com/jqlang/jq/ec7db6d9602c0d837246c7514139b8795f0eb41f/docs/public/icon.svg) | Creative Commons CC BY 3.0; notice below |
| `pipx.svg` | pipx | Simple Icons `pipx` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/pipx.svg), package [16.40.0][si16]), drawn from https://github.com/pypa/pipx/blob/fc9c95349cfcec1d886c26b70329257de53e10cb/logo.svg | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself |
| `ollama.svg` | Ollama | [official SVG](https://raw.githubusercontent.com/ollama/ollama/07bf76bd3dc4d6d28f7bbabeb1aa1391b42f0721/docs/favicon.svg) | MIT License; notice below |
| `pnpm.svg` | pnpm | Simple Icons `pnpm` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/pnpm.svg), package [16.40.0][si16]), drawn from https://pnpm.io/logos | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself |
| `tmux.svg` | tmux | [official SVG](https://raw.githubusercontent.com/tmux/tmux/68469b67668e12610b92afb7b00afee7e66e7e8d/logo/tmux-logo-1-color.svg), with the wordmark dropped | ISC; notice below |
| `nvim.svg` | Neovim | Simple Icons `neovim` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/neovim.svg), package [16.40.0][si16]), drawn from https://neovim.io | CC-BY-SA-3.0; notice below |
| `helm.svg` | Helm | [official SVG](https://raw.githubusercontent.com/cncf/artwork/c2e619cdf85e8bac090ceca7c0834c5cfedf9426/projects/helm/icon/black/helm-icon-black.svg) | no licence recorded; notice below |
| `kubectl.svg` | Kubernetes | [official SVG](https://raw.githubusercontent.com/cncf/artwork/c2e619cdf85e8bac090ceca7c0834c5cfedf9426/projects/kubernetes/icon/black/kubernetes-icon-black.svg) | no licence recorded; notice below |
| `just.svg` | just | Simple Icons `just` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/just.svg), package [16.40.0][si16]), drawn from https://just.systems | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself |
| `rustc.svg` | Rust | [official SVG](https://raw.githubusercontent.com/rust-lang/rust-artwork/7b54b6689dc310db2f301d7bcda847f016bd447c/logo/rust-logo-single-path.svg) | Creative Commons Attribution license (CC-BY); notice below |
| `llvm.svg` | LLVM | Simple Icons `llvm` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/llvm.svg), package [16.40.0][si16]), drawn from https://llvm.org/Logo.html | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself |
| `maven.svg` | Apache Maven | Simple Icons `apachemaven` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/apachemaven.svg), package [16.40.0][si16]), drawn from https://apache.org/logos | Apache-2.0; notice below |
| `curl.svg` | curl | Simple Icons `curl` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/curl.svg), package [16.40.0][si16]), drawn from https://curl.haxx.se/logo/ | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself |
| `llama-cpp.svg` | llama.cpp | [official SVG](https://raw.githubusercontent.com/ggml-org/llama-brand/9e91eb167731ae69a3f2108b3b577b6baf32dede/logo/svg/icon/icon-light.svg) | CC BY-NC 4.0; additional redistribution permission in BRAND-USAGE.md; notice below |
| `starship.svg` | Starship | Simple Icons `starship` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/starship.svg), package [16.40.0][si16]), drawn from https://starship.rs | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself |
| `git-lfs.svg` | Git LFS | Simple Icons `gitlfs` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/gitlfs.svg), package [16.40.0][si16]), drawn from https://git-lfs.github.com | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself |
| `htop.svg` | htop | Simple Icons `htop` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/htop.svg), package [16.40.0][si16]), drawn from https://github.com/htop-dev/htop/blob/03d5e4746f53bd07daf68638d714a7fec336297b/htop.svg | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself |
| `qemu.svg` | QEMU | Simple Icons `qemu` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/qemu.svg), package [16.40.0][si16]), drawn from https://wiki.qemu.org/Logo | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself |
| `rclone.svg` | Rclone | [official SVG](https://raw.githubusercontent.com/rclone/rclone/9e3390b7c5cb0a16d0a2a89ae6c1cd4fb1120569/graphics/logo/svg/logo_symbol_on_light_mono.svg), with the source's clip path ignored | no licence recorded |
| `bat.svg` | bat | Simple Icons `bat` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/bat.svg), package [16.40.0][si16]), drawn from https://github.com/sharkdp/bat/blob/018a4826211b8b486883b720a5daa65eca2d4604/doc/logo-header.svg | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself |
| `hugo.svg` | Hugo | Simple Icons `hugo` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/hugo.svg), package [16.40.0][si16]), drawn from https://gohugo.io | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself |
| `tailscale.svg` | Tailscale | Simple Icons `tailscale` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/tailscale.svg), package [16.40.0][si16]), drawn from https://tailscale.com/press | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself |
| `btop.svg` | btop++ | [official artwork, converted](https://raw.githubusercontent.com/aristocratos/btop/81e59d7b183c2fafc0b692b6c65b075279986a31/Img/icon.svg) | Apache License 2.0; notice below |
| `flux.svg` | Flux | [official SVG](https://raw.githubusercontent.com/cncf/artwork/c2e619cdf85e8bac090ceca7c0834c5cfedf9426/projects/flux/icon/black/flux-icon-black.svg) | custom; notice below |
| `argocd.svg` | Argo CD | [official SVG](https://raw.githubusercontent.com/cncf/artwork/c2e619cdf85e8bac090ceca7c0834c5cfedf9426/projects/argo/icon/black/argo-icon-black.svg) | no licence recorded; notice below |
| `fastlane.svg` | fastlane | Simple Icons `fastlane` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/fastlane.svg), package [16.40.0][si16]), drawn from https://github.com/fastlane/fastlane.tools/blob/19ff41a6c0f27510a7a7879e6944809d40ab382e/assets/img/logo-mobile.svg | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself |
| `ruff.svg` | Ruff | Simple Icons `ruff` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/ruff.svg), package [16.40.0][si16]), drawn from https://astral.sh/ruff | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself |
| `pre-commit.svg` | pre-commit | Simple Icons `precommit` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/precommit.svg), package [16.40.0][si16]), drawn from https://github.com/pre-commit/pre-commit.com/blob/f263cdbcf46f97e1bd6229f2ab6d27bf8290ca88/logo.svg | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself |
| `sqlite.svg` | SQLite | Simple Icons `sqlite` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/sqlite.svg), package [16.40.0][si16]), drawn from https://github.com/sqlite/sqlite/blob/43e862723ec680542ca6f608f9963c0993dd7324/art/sqlite370.eps | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself |
| `tilt.svg` | Tilt | [official artwork, converted](https://raw.githubusercontent.com/tilt-dev/tilt/798252a38d51f1d832854b8e082118ef184feb3f/web/src/assets/svg/logo.svg) | the Apache License, Version 2.0; notice below |
| `hf.svg` | Hugging Face CLI | Simple Icons `huggingface` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/huggingface.svg), package [16.40.0][si16]), drawn from https://huggingface.co/brand | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself |
| `tofu.svg` | OpenTofu | Simple Icons `opentofu` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/opentofu.svg), package [16.40.0][si16]), drawn from https://github.com/opentofu/brand-artifacts/blob/0d4d0d6050ca0ff06471400bc3249a64c145f659/symbol-only/transparent/SVG/on-light-mono.svg | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself |
| `poetry.svg` | Poetry | Simple Icons `poetry` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/poetry.svg), package [16.40.0][si16]), drawn from https://python-poetry.org | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself |
| `task.svg` | Task | [official SVG](https://raw.githubusercontent.com/go-task/task/ca3c0cd16a760b2832ef53d2ccaa81e22c4cea44/website/src/public/img/logo_mono.svg) | The MIT License (MIT); notice below |
| `mpv.svg` | mpv | Simple Icons `mpv` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/mpv.svg), package [16.40.0][si16]), drawn from https://github.com/mpv-player/mpv/blob/da400ed3a9b54408d1b5112855a7281380a1ef52/etc/mpv.svg | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself |
| `jupyterlab.svg` | JupyterLab | [official SVG](https://raw.githubusercontent.com/jupyter/design/969b623cd3b7428822a758952b8a7d6646fff658/logos/Logo%20Mark/logomark-notext-blackbody-blackmoons/logomark-notext-blackbody-blackmoons.svg) | BSD 3-Clause License; notice below |
| `caddy.svg` | Caddy | Simple Icons `caddy` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/caddy.svg), package [16.40.0][si16]), drawn from https://caddyserver.com | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself |
| `zig.svg` | Zig | [official SVG](https://raw.githubusercontent.com/ziglang/logo/6446ba8e37a0651da720d8869e1ce9264fa0c0b9/zig-mark.svg) | Attribution-ShareAlike 4.0 International (CC BY-SA 4.0); notice below |
| `httpie.svg` | HTTPie | [official SVG](https://raw.githubusercontent.com/httpie/cli/5b604c37c6c67e18e7c3e9aee6c88a8c22b98345/docs/httpie-logo.svg), with five of its six paths dropped | no licence recorded |
| `railway.svg` | Railway CLI | Simple Icons `railway` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/railway.svg), package [16.40.0][si16]), drawn from https://railway.app | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself |
| `svn.svg` | Apache Subversion | Simple Icons `subversion` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/subversion.svg), package [16.40.0][si16]), drawn from https://subversion.apache.org/logo | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself |
| `yarn.svg` | Yarn | Simple Icons `yarn` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/yarn.svg), package [16.40.0][si16]), drawn from https://github.com/yarnpkg/assets/blob/76d30ca2aebed5b73ea8131d972218fb860bd32d/yarn-kitten-circle.svg | CC-BY-4.0; notice below |
| `sentry-cli.svg` | Sentry CLI | Simple Icons `sentry` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/sentry.svg), package [16.40.0][si16]), drawn from https://sentry.io/branding/ | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself |
| `syncthing.svg` | Syncthing | Simple Icons `syncthing` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/syncthing.svg), package [16.40.0][si16]), drawn from https://github.com/syncthing/syncthing/blob/bdfd0f0548d2f6fc4b5500690dbd383baa3b0561/assets/logo-only.svg | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself |
| `pulumi.svg` | Pulumi | Simple Icons `pulumi` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/pulumi.svg), package [16.40.0][si16]), drawn from https://www.pulumi.com | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself |
| `elixir.svg` | Elixir | Simple Icons `elixir` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/elixir.svg), package [16.40.0][si16]), drawn from https://github.com/elixir-lang/elixir-lang.github.com/tree/031746384ee23b9be19298c92a9699c56cc05845/images/logo | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself |
| `prettier.svg` | Prettier | Simple Icons `prettier` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/prettier.svg), package [16.40.0][si16]), drawn from https://github.com/prettier/prettier-logo/blob/06997b307e0608ebee2044dafa0b9429d6b5a103/images/prettier-icon-clean-centred.svg | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself |
| `kotlin.svg` | Kotlin | Simple Icons `kotlin` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/kotlin.svg), package [16.40.0][si16]), drawn from https://www.jetbrains.com/company/brand/logos/ | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself |
| `hx.svg` | Helix | Simple Icons `helix` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/helix.svg), package [16.40.0][si16]), drawn from https://helix-editor.com | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself |
| `sphinx.svg` | Sphinx | [official SVG](https://raw.githubusercontent.com/sphinx-doc/sphinx/456bf308c6fdf530a7f3e03098462470381bca93/doc/_static/favicon.svg), with its `<style>` element dropped | no licence recorded |
| `prometheus.svg` | Prometheus | [official SVG](https://raw.githubusercontent.com/cncf/artwork/c2e619cdf85e8bac090ceca7c0834c5cfedf9426/projects/prometheus/icon/black/prometheus-icon-black.svg) | no licence recorded; notice below |
| `bazel.svg` | Bazel | Simple Icons `bazel` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/bazel.svg), package [16.40.0][si16]), drawn from https://bazel.build | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself |
| `asciinema.svg` | asciinema | Simple Icons `asciinema` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/asciinema.svg), package [16.40.0][si16]), drawn from https://github.com/asciinema/asciinema-logo/blob/1c743621830c0d8c92fd0076b4f15f75b4cf79f4/logo-red.svg | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself |
| `tsc.svg` | TypeScript | [official SVG](https://raw.githubusercontent.com/microsoft/TypeScript-Website/4d5141c3fdf9c241ee2f1a8cf9042c7334778924/packages/typescriptlang-org/static/branding/ts-logo-single-color-black.svg) | no licence recorded |
| `php.svg` | PHP | Simple Icons `php` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/php.svg), package [16.40.0][si16]), drawn from the [PHP logo][php-logo] | CC BY-SA 4.0; notice below |
| `ruby.svg` | Ruby | Simple Icons `ruby` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/ruby.svg), package [16.40.0][si16]), drawn from the [Ruby logo][ruby-logo] | CC BY-SA 2.5; notice below |
| `deno.svg` | Deno | [official docs SVG](https://raw.githubusercontent.com/denoland/docs/4677938916e6542544bef82205d0b2c451c9c510/static/img/logo.svg), with the white backing disc removed | MIT; notice below |
| `perl.svg` | Perl | [community camel SVG](https://raw.githubusercontent.com/metacpan/perl-assets/d942561f594feab70c7a8905d70d675c4bdd4d31/blessed/exports/perl-096-64.svg), with the white backing removed | CC BY 4.0; notice below |
| `python.svg` | Python | Simple Icons `python` ([SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/python.svg), package [16.40.0][si16]), drawn from the [Python logos page](https://www.python.org/community/logos/). The mask keeps the pinned drawing's path data. The [PSF trademark FAQ][psf-faq] says: “The exact outline of the "two snakes" logo must be retained. In particular, the space between the "snakes", under the "chins", and the size of the "eyes" must exactly match the true logo.” The same FAQ also says: “Color changes to the logo are fine.” | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself |
| `lazygit.svg` | lazygit | Drawn for rex-gui: a commit graph. No upstream logo used. | Original to this repository, under its terms |
| `k9s.svg` | K9s | Drawn for rex-gui: a dog's paw print. No K9s logo or Kubernetes helm wheel used. | Original to this repository, under its terms |
| `fzf.svg` | fzf | Drawn for rex-gui: a funnel. No upstream header artwork used. | Original to this repository, under its terms |
| `yazi.svg` | Yazi | Drawn for rex-gui after the [Yazi logo](https://github.com/sxyazi/yazi/blob/d41cd5684e03eaa80e9201a114ad51f966bb56b7/assets/logo.png): a one-colour duck without the orange disc or shading | MIT; notice below |
| `zellij.svg` | Zellij | Drawn for rex-gui after the [Zellij logo](https://github.com/zellij-org/zellij/blob/714eaffd95cfda59f2bf84350a91fe05327d25d3/assets/logo.svg): a continuous hexagon around a `>_` prompt, without the coloured segments | MIT; notice below |
| `vim.svg` | Vim | Drawn for rex-gui: a geometric lowercase “vi”. No upstream geometry used. Tint uses `#009933`, the green face of the diamond in [Vim's logo SVG][vim-logo]. | Original to this repository, under its terms |
| `emacs.svg` | GNU Emacs | Drawn for rex-gui: a lowercase “e” between Lisp parentheses. No upstream logo used. | Original to this repository, under its terms |
| `openclaw.svg` | OpenClaw | [Pinned SVG](https://raw.githubusercontent.com/openclaw/openclaw/5fe39c7cfedca68684eb7992b457818ee0583630/ui/src/assets/brand/openclaw-horizontal-light-text.svg); retrieved 2026-12-08, source SHA-256 `ddb068c1460260fa24b410945420cf4704600b9073fe91c678aab365bf1b7afd`; fitted 24 × 24 coverage mask (`--drop g:2 --drop circle:2 --drop circle:3 --ignore-stroke --keep-fill url(#clash-compact-gradient)`); mask SHA-256 `26625daa0f955a55cf28fa3ef0828ef957e63f53126a41254017f3d44b87b4b1` | No artwork-specific licence or trademark grant verified. Policy `silent`: no separate policy found |
| `hermes.svg` | Hermes Agent | [Pinned SVG](https://raw.githubusercontent.com/NousResearch/hermes-agent/81137b92d4f8937d779c47385bd115e80af31392/assets/nous-girl-black.svg); retrieved 2026-12-08, source SHA-256 `d105c5357560610b0d5357b0311e89f814ea7b5e86203d922a3386572c8e66ef`; fitted 24 × 24 coverage mask; mask SHA-256 `832746f16a5a04e61c0edb51b38cfcc4880464008da2322bd339f8de198f1ace` | MIT License for software source code, followed by the Third-Party Credentials and Fork Notice. No separate artwork licence or trademark policy stated. Policy `silent`: [upstream record](https://github.com/NousResearch/hermes-agent/blob/81137b92d4f8937d779c47385bd115e80af31392/LICENSE) — “The MIT License above applies to the software source code and does not grant permission to reuse Nous Research's registered client credentials.” |
| `flutter.svg` | Flutter | [Pinned SVG](https://raw.githubusercontent.com/simple-icons/simple-icons/16.40.0/icons/flutter.svg), from [recorded first-party source](https://flutter.dev/brand); retrieved 2026-12-08, source SHA-256 `3f268e6fd52e538478ec299cef53cfd85a1c3454b5eb4c7997dd2e21e6b7d741`; fitted 24 × 24 coverage mask; mask SHA-256 `f461f5875552d1ca9b01a6da93b56767a1640234b15d653bf2a22f3bbfe8bcc7` | CC0-1.0 per Simple Icons package licence, subject to its explicit reservation of trademark rights. Policy `restricted`: [upstream record](https://flutter.dev/brand) — “Do not alter or use the Flutter mark in a way that may be confusing or misleading, and never use Flutter branding as the most prominent element on your page.” |
| `node.svg` | Node.js | [Pinned SVG](https://raw.githubusercontent.com/simple-icons/simple-icons/16.40.0/icons/nodedotjs.svg), from [recorded first-party source](https://nodejs.org/en/about/branding); retrieved 2026-12-08, source SHA-256 `021851b758cde7d3e04819c3ac02047d0ff281c712e8387afa0c76a6dac6db6c`; fitted 24 × 24 coverage mask; mask SHA-256 `b024ab485a283d9818fb4fdf7177a29467a7ce7c9a9eab4d27e4bf6413a65af5` | Simple Icons collection CC0-1.0; underlying icon licence not established. OpenJS trademark policy restricts alteration. Policy `restricted`: [upstream record](https://trademark-policy.openjsf.org/) — “A trademark must not be altered or amended in any way.” |
| `playwright.svg` | Playwright | [Pinned SVG](https://raw.githubusercontent.com/microsoft/playwright/a859fdd96a2cecded7311f00f6fa09b40b1c49b9/packages/trace-viewer/public/playwright-logo.svg); retrieved 2026-12-08, source SHA-256 `6b0a4367bdeab10995bc239278f04c68c10e48adbec15e799e01909a0d66dcb9`; fitted 24 × 24 coverage mask (`--keep-fill #2ead33 --keep-fill #e2574c`); mask SHA-256 `9664ee25654559dea9f0936af189807dce23b6ca66a03114b9168b24a7b213f2` | No artwork-specific licence recorded. Policy `restricted`: [upstream record](https://www.microsoft.com/en-us/legal/intellectualproperty/trademarks) — “Many uses, including our logos, app and product icons, and other designs, will require a license first.” |
| `bun.svg` | Bun | [Pinned SVG](https://raw.githubusercontent.com/simple-icons/simple-icons/16.40.0/icons/bun.svg), from [recorded first-party source](https://bun.sh/press-kit); retrieved 2026-12-08, source SHA-256 `f356fc1ec5659e73e9b1e881ef2785a4fc4e0e3d82b446e6484f55303546dc6d`; fitted 24 × 24 coverage mask; mask SHA-256 `f56c37262159582b90765eb313c3b1693fc88bd1379898c1ef4d62595e9815b7` | Simple Icons collection CC0-1.0; underlying icon licence not established. The Bun press kit restricts recolouring. Policy `restricted`: [upstream record](https://bun.com/press-kit) — “Please don't stretch, recolour or put a hat on the bun without asking.” |
| `storybook.svg` | Storybook | [Pinned SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/storybook.svg), from [recorded first-party source](https://github.com/storybookjs/brand/tree/6f4d67f65f8275c53c310a73a8da6c6e96c8488c); retrieved 2026-12-08, source SHA-256 `2529655d47de7de698f24dae9d60110099eed456c64eac63d3cc866cd773c9c6`; fitted 24 × 24 coverage mask; mask SHA-256 `eb6f846aebc9cb4bc4e9ebb9ce0ff3a1be3f15a6e100c2c28f1cbe5585f5660e` | MIT License Policy `permits`: [upstream record](https://raw.githubusercontent.com/storybookjs/brand/92d14f36956244f79d5d9833386367e0e1e9bde5/LICENSE) — “Permission is hereby granted , free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the followingconditions:” |
| `vite.svg` | Vite | [Pinned SVG](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/vite.svg), from [recorded first-party source](https://github.com/voidzero-dev/community-design-resources/blob/55902097229cf01cf2a4ceb376f992f5cf306756/brand-assets/vite/vite-icon-color-bracketless.svg); retrieved 2026-12-08, source SHA-256 `642bb261d6476ddf326b8ed7757543b3443a93a77fef1e434021fc201defa21c`; fitted 24 × 24 coverage mask; mask SHA-256 `39602cb01cc90444174d9f6adab7c70e6ccd8b8e9196bbc183fcfbdc800eee96` | CC0 1.0 Universal; https://creativecommons.org/publicdomain/zero/1.0/ Policy `restricted`: [upstream record](https://raw.githubusercontent.com/voidzero-dev/community-design-resources/6395a5db8e726625f36483d1cd64f6dcd210d3c5/LICENSE) — “All assets in this repository are licensed under CC BY-NC-SA 4.0 and may not be used for commercial purposes, promotional activities, endorsement, or to imply partnership or affiliation without explicit permission.” |
| `redis.svg` | Redis | [Pinned SVG](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/redis.svg), from [recorded first-party source](https://redis.io/brand-guidelines); retrieved 2026-12-08, source SHA-256 `428b86deb14c8bdacdcdf75987fe454f367bcd078a7e4ae3f84de29aa5bdf136`; fitted 24 × 24 coverage mask; mask SHA-256 `4bf197db5659e1e3b80a1f0c174293c30101bcee4ef89262fba0bfecaedb3773` | CC0 1.0 Universal; https://creativecommons.org/publicdomain/zero/1.0/ Policy `silent`: no separate policy found |
| `docker.svg` | Docker | [Pinned SVG](https://raw.githubusercontent.com/simple-icons/simple-icons/16.40.0/icons/docker.svg), from [recorded first-party source](https://www.docker.com/company/newsroom/media-resources/); retrieved 2026-12-08, source SHA-256 `e91474e8e2ee0af54cb42104a0616625f678479a91c4a2bcbd2284352d78b57d`; fitted 24 × 24 coverage mask; mask SHA-256 `bc73ef40d24f599c981b2621fb87ac60705adcd20821b0ff255af45991f946d8` | CC0-1.0 per Simple Icons package licence, subject to its explicit reservation of trademark rights. Policy `restricted`: [upstream record](https://www.docker.com/company/newsroom/media-resources/) — “Don’t alter the mark or place it on backgrounds that compromise its clarity and legibility.” |
| `cline.svg` | Cline | [Pinned SVG](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/cline.svg), from [recorded first-party source](https://cline.bot/assets/branding/logos/cline-wordmark-black.svg); retrieved 2026-12-08, source SHA-256 `af83bfdd6ca92ff6ff473b06233f0d7f5c375771f539c3b401fdf992960e6b05`; fitted 24 × 24 coverage mask; mask SHA-256 `d4330d721ed1adeb03548ef32cf92a6fdbfa72ae1d1d6e79cada3c496bb33670` | CC0-1.0 (Simple Icons 16.40.0; package LICENSE.md) Policy `silent`: no separate policy found |
| `ansible.svg` | Ansible | [Pinned SVG](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/ansible.svg), from [recorded first-party source](https://www.ansible.com/logos); retrieved 2026-12-08, source SHA-256 `dde263ada8ced6d3ce092f9046fba6224eac3afae87274d912cef45210f8fff6`; fitted 24 × 24 coverage mask; mask SHA-256 `c7cf8b957c5cbe1ab84431862007a34f28b91468f5e6936d4c379c86cf0243b7` | Simple Icons package CC0 1.0; icon-level licence not stated in local metadata. https://github.com/simple-icons/simple-icons/blob/16.40.0/LICENSE.md Policy `silent`: [upstream record](https://www.ansible.com/logos) |
| `daytona.svg` | Daytona | [Pinned SVG](https://www.daytona.io/favicon.svg); retrieved 2026-12-08, source SHA-256 `0b2579e4b520ad7aa6a4932b59d45fa40eedb46bbe02b2613c47add6d8426ca7`; fitted 24 × 24 coverage mask after source-vector extraction (`visible-paths`); mask SHA-256 `26851a32d43c5dfdd77f182c81f0044f68e5e706c3623a07b003aae24bb7a623` | No separate artwork licence verified. Policy `silent`: no separate policy found |
| `swift.svg` | Swift | [Pinned SVG](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/swift.svg), from [recorded first-party source](https://developer.apple.com/swift/resources/); retrieved 2026-12-08, source SHA-256 `b3d5f49cc459b7a3417db134ec70052c30305c3799d0f854796544c52c18a4bc`; fitted 24 × 24 coverage mask; mask SHA-256 `16724eb116a4b9792b7375f1f13ab8120b3e911ef1c710c037a2221894bfca86` | CC0 1.0 Universal; https://creativecommons.org/publicdomain/zero/1.0/ Policy `silent`: no separate policy found |
| `webpack.svg` | webpack | [Pinned SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/webpack.svg), from [recorded first-party source](https://webpack.js.org/branding); retrieved 2026-12-08, source SHA-256 `008cdbfc39bf3658a8d69d941361917023e93b45e7a87769009dee4e4b014b16`; fitted 24 × 24 coverage mask; mask SHA-256 `f9ee5e5d5dce54a6edcb3042c73af448e5ff0297745b28ed28189c2b918aea54` | Custom; see webpack/media LICENSE and OpenJS policy. Policy `restricted`: [upstream record](https://raw.githubusercontent.com/webpack/media/3fff8f411dd08b821ca85b71ce72d5929348d56e/LICENSE) — “Use of the webpack name and logo are subject to the terms of the JS Foundation Trademark Policy which is available at https://trademark-policy.openjsf.org/” |
| `nuxt.svg` | Nuxt | [Pinned SVG](https://raw.githubusercontent.com/nuxt/nuxt.com/b018927cf8017cb953cbf30fef0ab64d9aab5213/public/assets/design-kit/icon-black.svg); retrieved 2026-12-08, source SHA-256 `10f920aa548afdb7fe6f3fea59f366541c8ed0f5272cad4901f656acb506ac36`; fitted 24 × 24 coverage mask; mask SHA-256 `ccbbe556c33af86d1501f0daa3b410b44584f4579d8df3feec56796275ccd787` | No artwork-specific licence recorded. Policy `silent`: no separate policy found |
| `typst.svg` | Typst | [Pinned SVG](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/typst.svg), from [recorded first-party source](https://typst.app); retrieved 2026-12-08, source SHA-256 `508ce221d875bd4936576578c3035dd7d697efa97efcea80881b7699b3cafe0f`; fitted 24 × 24 coverage mask; mask SHA-256 `d5b88c504fc84cb48ac438abf95a1a4e2d32b96248cf57dd11c06b5d882a1b43` | CC0 1.0 Universal; https://creativecommons.org/publicdomain/zero/1.0/ Policy `silent`: no separate policy found |
| `goose.svg` | goose | [Pinned SVG](https://raw.githubusercontent.com/block/goose/f49f860f4be727bec73925dd2609510da8bdeae0/ui/desktop/src/images/icon.svg); retrieved 2026-12-08, source SHA-256 `b4a9ab0aa1da378732f41c0e00733e7a37c9b97bab368ea6fddc25821ddbefc2`; fitted 24 × 24 coverage mask (`--drop rect`); mask SHA-256 `1ab129ab050faaf27695154f55b4d7bde9461304dab6b8bdfa7f4cf2ab5f6295` | Apache License, Version 2.0 (repository); no separate artwork-specific terms verified. Policy `silent`: [upstream record](https://github.com/block/goose/blob/f49f860f4be727bec73925dd2609510da8bdeae0/LICENSE) — “Apache License Version 2.0, January 2004” |
| `gatsby.svg` | Gatsby CLI | [Pinned SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/gatsby.svg), from [recorded first-party source](https://www.gatsbyjs.com/guidelines/logo); retrieved 2026-12-08, source SHA-256 `76d11eb40de10f66a386b902def9984038e0db66becde77e03d50036524512f0`; fitted 24 × 24 coverage mask; mask SHA-256 `4a55371d2f517fa07208b757d15ccf5c2fa25f8e7a2e9bee8ff646c372397175` | Simple Icons collection CC0-1.0; underlying artwork licence not established. Policy `restricted`: [upstream record](https://www.gatsbyjs.com/guidelines/logo) — “Do not change the typeface, or recreate, or manipulate the wordmark and/or the icon” |
| `expo.svg` | Expo | [Pinned SVG](https://raw.githubusercontent.com/simple-icons/simple-icons/16.40.0/icons/expo.svg), from [recorded first-party source](https://expo.dev/brand/); retrieved 2026-12-08, source SHA-256 `fe31b54a038878735a20ff497c6b250221707047785a324c4f7ef83228f40c6a`; fitted 24 × 24 coverage mask; mask SHA-256 `18f6456edc3bce30dd404a81f89d59452bde43fa1c3c14b2db9c0ceeaa93c544` | CC0-1.0 per Simple Icons package licence, subject to its explicit reservation of trademark rights. Policy `silent`: [upstream record](https://expo.dev/brand/) |
| `etcdctl.svg` | etcdctl | [Pinned SVG](https://raw.githubusercontent.com/cncf/artwork/99e5ecd550bc065e5af27e55e9e64652ad6f6111/projects/etcd/icon/black/etcd-icon-black.svg); retrieved 2026-12-08, source SHA-256 `11f1f3a94d61ecc2440c424f1848d6b68af4187c62decbf5813baad13a316fd3`; fitted 24 × 24 coverage mask; mask SHA-256 `2e604f23ecceaed5a1d132dffc4ba97342509e1e799f495e3ec2aeaf1b282f85` | No separate copyright grant verified; Linux Foundation trademark policy. Policy `restricted`: [upstream record](https://www.linuxfoundation.org/legal/trademark-usage) — “A trademark should not be altered or amended in any way.” |
| `clickhouse.svg` | ClickHouse client | [Pinned SVG](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/clickhouse.svg), from [recorded first-party source](https://github.com/ClickHouse/ClickHouse/blob/12bd453a43819176d25ecf247033f6cb1af54beb/website/images/logo-clickhouse.svg); retrieved 2026-12-08, source SHA-256 `9fa7c12613763111ca26bbc1fe10994960028bc3da9faf47247de231a0b27589`; fitted 24 × 24 coverage mask; mask SHA-256 `1d36fcd0a51ed185541a8b2f0beb55b7820b9b175b444f6ca3657a0278b18a15` | Simple Icons package CC0 1.0; icon-level licence not stated in local metadata. https://github.com/simple-icons/simple-icons/blob/16.40.0/LICENSE.md Policy `silent`: [upstream record](https://github.com/ClickHouse/ClickHouse/blob/12bd453a43819176d25ecf247033f6cb1af54beb/website/images/logo-clickhouse.svg) |
| `cypress.svg` | Cypress | [Pinned SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/cypress.svg), from [recorded first-party source](https://www.cypress.io/press-kit); retrieved 2026-12-08, source SHA-256 `108ddd6eb4dbf3ac4c0e9d172be30b33128c078a1f1719b422f3c590a205b216`; fitted 24 × 24 coverage mask; mask SHA-256 `a8ab9635dce5f0bd2c003b29ce774b0102d89565f965992d2c03820673da2329` | Simple Icons collection CC0-1.0; underlying artwork licence not established. Policy `restricted`: [upstream record](https://www.cypress.io/terms-of-use) — “Cypress trademarks may only be used publicly with permission from Cypress.” |
| `brew.svg` | Homebrew | [Pinned SVG](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/homebrew.svg), from [recorded first-party source](https://github.com/Homebrew/brew.sh/blob/2e576aaca83e62dda41a188597bb4bd20e75e385/assets/img/homebrew.svg); retrieved 2026-12-08, source SHA-256 `59aef3ad19dca4db571725f87312f19ec2633fdedc85831a0d556798c1813549`; fitted 24 × 24 coverage mask; mask SHA-256 `7b41048db5ee97deac27ba2c0f7c2d81d0c9944362908048aa6319b7b80be3f0` | No icon-specific licence recorded in Simple Icons metadata; Simple Icons is CC0 but warns individual icons may not be. Policy `silent`: no separate policy found |
| `terraform.svg` | Terraform | [Pinned SVG](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/terraform.svg), from [recorded first-party source](https://www.hashicorp.com/brand); retrieved 2026-12-08, source SHA-256 `9c3737d360a174afec8fa0208332a3991f087ea0b7bacb1eea16598883e1a730`; fitted 24 × 24 coverage mask; mask SHA-256 `2f7654e4b5c98170b0ea9952eab7977597c17c90f37e5eb8941b5bbdbcabf2ec` | CC0 1.0 Universal; https://creativecommons.org/publicdomain/zero/1.0/ Policy `silent`: no separate policy found |
| `julia.svg` | Julia | [Pinned SVG](https://raw.githubusercontent.com/JuliaLang/julia-logo-graphics/13d22895e5cc62d12750760f853efa5f29e33baa/images/julia-dots.svg); retrieved 2026-12-08, source SHA-256 `cd3dadc41ef776bfcaf4f10b2320e07623f9dc8c9cb6d51960b47f2ec91c059c`; fitted 24 × 24 coverage mask; mask SHA-256 `5a5aa286bbc4235cffa0de09669ed715ae63289688ae21637fedb195b76b5ae3` | Creative Commons “BY-NC-SA” 4.0 License. Policy `restricted`: [upstream record](https://raw.githubusercontent.com/JuliaLang/julia-logo-graphics/13d22895e5cc62d12750760f853efa5f29e33baa/LICENSE.md) — “You may not use the material for commercial purposes.” |
| `airflow.svg` | Apache Airflow | [Pinned SVG](https://raw.githubusercontent.com/apache/airflow/9fe8f5c5b355bdde8b0259a4ffd6f62d0725efa0/registry/public/favicon.svg); retrieved 2026-12-08, source SHA-256 `bf610b2742eda83ff07355f9295a41ec395bb6c7a6ef74e3f1c935c113c44d4d`; fitted 24 × 24 coverage mask; mask SHA-256 `0a249ebd4dabfbf3dccbd5ff5db5742edbde4d0f2ef0f51bf4c59ca7a63759c5` | Apache License, Version 2.0; the project NOTICE is below. Policy `restricted`: [upstream record](https://www.apache.org/foundation/marks/) — “The VP, Brand Management, a member of the Brand Management Committee, or the relevant Apache project's VP must approve in writing all other uses of Apache Foo (and similar) graphic logos.” |
| `gh.svg` | GitHub CLI | [Pinned SVG](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/github.svg), from [recorded first-party source](https://github.com/logos); retrieved 2026-12-08, source SHA-256 `3bf8cceead820aec50d4ee825a3fd02c5a1cd6665cc9cf4cbf3d9c8861a204bb`; fitted 24 × 24 coverage mask; mask SHA-256 `2df113d9d30bda7e460eeb7bf59793e40277b11aeb38888e0f27606c7fc49a8e` | No icon-specific licence recorded in Simple Icons metadata; Simple Icons is CC0 but warns individual icons may not be. Policy `restricted`: [upstream record](https://brand.github.com/foundations/logo#usage) — “Do not use GitHub trademarks, logos, or artwork without GitHub’s prior written permission.” |
| `jest.svg` | Jest | [Pinned SVG](https://raw.githubusercontent.com/jestjs/jest/aa88f7cf0bfc7a3a2efbfcab97914886b22d4454/website/static/img/favicon/safari-pinned-tab.svg); retrieved 2026-12-08, source SHA-256 `88acd5648efdfe0fa8175013e4e4949bd4b7ff75ca9e7ea3c9c2a9e452cdb1da`; fitted 24 × 24 coverage mask; mask SHA-256 `78f361e32b347d4928af2e3788c569ff45da4adb75416211909bb4703a69aa33` | No artwork-specific licence recorded. Policy `silent`: no separate policy found |
| `spark.svg` | Apache Spark | [Pinned SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/apachespark.svg), from [recorded first-party source](https://apache.org/logos); retrieved 2026-12-08, source SHA-256 `3d7bc046bb2d203cc667c1e2ff9460e082dafe2505c60885a60ac8cff5821bac`; fitted 24 × 24 coverage mask; mask SHA-256 `044e34eb2d7782f44b70c7369dba7b2f61ed2ff2ccd4af004dab7350dff063a3` | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself. Policy `restricted`: [upstream record](https://www.apache.org/foundation/marks/) — “The VP, Brand Management, a member of the Brand Management Committee, or the relevant Apache project's VP must approve in writing all other uses of Apache Foo (and similar) graphic logos.” |
| `babel.svg` | Babel | [Pinned SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/babel.svg), from [recorded first-party source](https://github.com/babel/website/blob/93330158b6ecca1ab88d3be8dbf661f5c2da6c76/website/static/img/babel-black.svg); retrieved 2026-12-08, source SHA-256 `14272cc15d2c2b4df0767dd95b6017efc674ee32d3a37c65379350682d0cbf96`; fitted 24 × 24 coverage mask; mask SHA-256 `e8a0b2214b827caab54aad5e51f5b9410bf89429661f41c3e74691d292d2e18c` | Simple Icons collection CC0-1.0; underlying artwork licence not established. Policy `silent`: no separate policy found |
| `duckdb.svg` | DuckDB | [Pinned SVG](https://raw.githubusercontent.com/simple-icons/simple-icons/16.40.0/icons/duckdb.svg), from [recorded first-party source](https://duckdb.org); retrieved 2026-12-08, source SHA-256 `2d53f8978d58ac12411fc618569a492922bb15e3e1798b56ba1511e72c62f826`; fitted 24 × 24 coverage mask; mask SHA-256 `b79791a6995c1d201b5eeff78c3bfe85bfbbab8f534ae6446ef13aff739220d7` | CC0-1.0 per Simple Icons package licence, subject to its explicit reservation of trademark rights. Policy `silent`: [upstream record](https://duckdb.org/foundation/visual_identity.html) |
| `esbuild.svg` | esbuild | [Pinned SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/esbuild.svg), from [recorded first-party source](https://github.com/evanw/esbuild/blob/ac542f913908d7326b65eb2e01f0559ed135a40e/images/logo.svg); retrieved 2026-12-08, source SHA-256 `a88b8a010587296270e0c8fce30f6c4fadba73ecf09275036b1e3b1b027ac9be`; fitted 24 × 24 coverage mask; mask SHA-256 `74ad0121b1d528fd3bda92ba422afacfc3f2eac77ef1fb21cd1efb172478c9c1` | Simple Icons collection CC0-1.0; underlying artwork licence not established. Policy `silent`: no separate policy found |
| `vault.svg` | Vault | [Pinned SVG](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/vault.svg), from [recorded first-party source](https://www.hashicorp.com/brand); retrieved 2026-12-08, source SHA-256 `92bea9266b1fa330db6d9f322030784e54bd60c10f49937fe79a222f62ed7b8c`; fitted 24 × 24 coverage mask; mask SHA-256 `7df3f194c075513785e425676c35b4c7564e7d02eacb04e907d80617df60fddf` | CC0 1.0 Universal; https://creativecommons.org/publicdomain/zero/1.0/ Policy `silent`: no separate policy found |
| `cua.svg` | Cua | [Pinned SVG](https://www.cua.ai/_spaces/brand/cua_logo_black_new.svg); retrieved 2026-12-08, source SHA-256 `50f24eb4795513f2b5cc8cb4b4c1f4b7e7a3f89b0453f6ab1e543320421359a9`; fitted 24 × 24 coverage mask; mask SHA-256 `090f9292137407043fcbf383a1011375289ed461dfc838c99bdcc2068f2bf155` | No separate artwork licence verified. Policy `silent`: no separate policy found |
| `k3s.svg` | K3s | [Pinned SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/k3s.svg), from [recorded first-party source](https://k3s.io); retrieved 2026-12-08, source SHA-256 `62169437de5296258255e0461db8a8cfabc9d51c4e2f5809fc158d3f93750903`; fitted 24 × 24 coverage mask; mask SHA-256 `c8de88a9b5ec499a26b7ab36e083e53ed93e87e62e381dd603bc100009b744c8` | No artwork-specific licence recorded. Policy `restricted`: [upstream record](https://www.linuxfoundation.org/legal/trademark-usage) — “A trademark should not be altered or amended in any way.” |
| `kafka.svg` | Apache Kafka | [Pinned SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/apachekafka.svg), from [recorded first-party source](https://apache.org/logos); retrieved 2026-12-08, source SHA-256 `659f015de2ae3aebdf75cf8b16ecff44026fee6031a4e98bc8102a19eef34c26`; fitted 24 × 24 coverage mask; mask SHA-256 `3e26ad14247852dbacc5db2fe16d9c8505e728acdeb8268406e87820245fe6ea` | Simple Icons collection, CC0-1.0; no licence recorded for the icon itself. Policy `restricted`: [upstream record](https://www.apache.org/foundation/marks/) — “The VP, Brand Management, a member of the Brand Management Committee, or the relevant Apache project's VP must approve in writing all other uses of Apache Foo (and similar) graphic logos.” |
| `swc.svg` | SWC | [Pinned SVG](https://raw.githubusercontent.com/swc-project/logo/3541c5953a9f497d7a69af80200c403918291e2b/svg/swc_black.svg); retrieved 2026-12-08, source SHA-256 `7793a6926124c1917bc6aa3b205cd1b4c7cd0895d559df6637898a5194a4f508`; fitted 24 × 24 coverage mask; mask SHA-256 `0ce369b484d2b83a3b7af8cfed8810a8e4bec17c14bb869f1b1ecab24934d5ba` | No artwork-specific licence recorded. Policy `silent`: no separate policy found |
| `podman.svg` | Podman | [Pinned SVG](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/podman.svg), from [recorded first-party source](https://podman.io); retrieved 2026-12-08, source SHA-256 `676f0e895fed6e004e2fbf55f364ba900ff1a6a6de26b78fb5066dde421e4e00`; fitted 24 × 24 coverage mask; mask SHA-256 `8946c7ff86af647895c8c244a845f92c7473d030c4af083baa8d75b3e7db0ac3` | CC0 1.0 Universal; https://creativecommons.org/publicdomain/zero/1.0/ Policy `restricted`: [upstream record](https://www.linuxfoundation.org/legal/trademark-usage) — “A trademark should not be altered or amended in any way.” |
| `jj.svg` | Jujutsu | [Pinned SVG](https://raw.githubusercontent.com/jj-vcs/jj/24d853fea0f51bf045ab760173aa65aeb9695ba2/web/docs/public/images/jj-logo.svg); retrieved 2026-12-08, source SHA-256 `36461ac6cb98c1652c3f1b40aa021635b90cd69b00199c3055e3dbb68dd32e29`; fitted 24 × 24 coverage mask (`--drop rect --keep-fill #42acde --keep-fill #2f9fdf`); mask SHA-256 `1334f052aa0ca8c7b49866a79fff9198ee74c3dbd068d60b874d617f6ba8c89c` | Apache License, Version 2.0 (project repository); no standalone logo clause verified. Policy `silent`: [upstream record](https://github.com/jj-vcs/jj/blob/24d853fea0f51bf045ab760173aa65aeb9695ba2/LICENSE) |
| `k6.svg` | Grafana k6 | [Pinned SVG](https://raw.githubusercontent.com/grafana/k6/9ef3a72591c74af04a930f83e3b12cfa0f09841d/assets/logo.svg); retrieved 2026-12-08, source SHA-256 `36136e114b6418cea0fc289915b2920e252084cd507e01b5d09c1513e09391de`; fitted 24 × 24 coverage mask; mask SHA-256 `8353553d04df264269916acc903d10dfd5ed80027ab6597b5fe4c1c90f5e243e` | No artwork-specific licence verified. Policy `silent`: no separate policy found |
| `turborepo.svg` | Turborepo | [Pinned SVG](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/turborepo.svg), from [recorded first-party source](https://vercel.com/geist/brands); retrieved 2026-12-08, source SHA-256 `ac2ca04b129601cb94809ef788778dd4ae1ade4123d7dcfb0810dc4a4d068519`; fitted 24 × 24 coverage mask; mask SHA-256 `b909cad8aa5440af961f57e1eecebadc35af7329d03fb045cce5049e8a49c8b4` | CC0 1.0 Universal; https://creativecommons.org/publicdomain/zero/1.0/ Policy `silent`: no separate policy found |
| `micro.svg` | Micro | [Pinned SVG](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/microeditor.svg), from [recorded first-party source](https://github.com/zyedidia/micro/blob/48645907ec55798b75723019dad75dba51bd97d7/assets/micro-logo-mark.svg); retrieved 2026-12-08, source SHA-256 `76f40a946fb3213040e723f6dee01f1dc5ba2362a1911e2eddfd2803be3bb99f`; fitted 24 × 24 coverage mask; mask SHA-256 `21dbafa69b1b92fa08c184b9f72689c1b931a9f91cafeef324269140182ccffe` | No icon-specific licence recorded in Simple Icons metadata; Simple Icons is CC0 but warns individual icons may not be. Policy `silent`: no separate policy found |
| `consul.svg` | Consul | [Pinned SVG](https://raw.githubusercontent.com/hashicorp/consul/f0d9b47d7afd4352f4a891ced1c6625fabac3f18/ui/packages/consul-ui/public/assets/favicon.svg); retrieved 2026-12-08, source SHA-256 `272907c8197814751e4012522bc5512ff259a936d38bb35b4fc6812ec862c0db`; fitted 24 × 24 coverage mask; mask SHA-256 `07b98e3f212bbec158022829ddd249e72f3a035256cfa5b5bc82b1c9425f1e4b` | No separate artwork licence verified. Policy `silent`: [upstream record](https://www.hashicorp.com/brand) |
| `mastra.svg` | Mastra | [Pinned SVG](https://mastra.ai/favicon/new-brand/icon.svg); retrieved 2026-12-08, source SHA-256 `b7efd2c13ff63e4cdd7088208c5b47f1b986214ceca24ba5231f060bd01c425a`; fitted 24 × 24 coverage mask (`--keep-fill #ffffff`); mask SHA-256 `9ee5f0d5e4404a9059ef47a560d63ce8f4250226a73afa9b6f18cd23beaf76b9` | No separate artwork licence verified. Policy `silent`: no separate policy found |
| `crush.svg` | Crush | [Pinned SVG](https://raw.githubusercontent.com/charmbracelet/crush/c534c311316d4001d59191fdb32da04ceadde1e8/internal/cmd/stats/heartbit.svg); retrieved 2026-12-08, source SHA-256 `18dbd031c970bd501f8e420896f4bf34b27bd2c460352286384f33cb61aad21f`; fitted 24 × 24 coverage mask; mask SHA-256 `e98c1781adb7be2d54723bdb597dd58299917524e1da6c35a746e282684b1c78` | Functional Source License, Version 1.1, MIT Future License (FSL-1.1-MIT) at the source pin; no separate mark grant stated. Policy `restricted`: [upstream record](https://github.com/charmbracelet/crush/blob/c534c311316d4001d59191fdb32da04ceadde1e8/LICENSE.md) — “Except for displaying the License Details and identifying us as the origin of the Software, you have no right under these Terms and Conditions to use our trademarks, trade names, service marks or product names.” |
| `kilo.svg` | Kilo | [Pinned SVG](https://raw.githubusercontent.com/Kilo-Org/kilocode/e7196efd2bf5603f177ad3883f48a9f796db0a10/packages/kilo-docs/public/favicon/favicon.svg); retrieved 2026-12-08, source SHA-256 `5b537e31ef6037cadc434390c5d38687b3752c37ea8c4e2a09b9d62b4fae4c78`; fitted 24 × 24 coverage mask (`--keep-fill #000000`); mask SHA-256 `0b031584937513e34966cf0f1561dba3e60245119eb2f9ba3e88a1b5d57b765a` | No artwork-specific licence recorded. Policy `silent`: no separate policy found |
| `eslint.svg` | ESLint | [Pinned SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/eslint.svg), from [recorded first-party source](https://eslint.org); retrieved 2026-12-08, source SHA-256 `6da8751e228367945e707607d0818db23848fa52e2992d22aecffd66f7124bbe`; fitted 24 × 24 coverage mask; mask SHA-256 `b16379dc06163e3b6a3a00119d64402c217c54a61a43e47a206365964e0c3bb6` | Simple Icons collection CC0-1.0; underlying artwork licence not established. Policy `restricted`: [upstream record](https://trademark-policy.openjsf.org/) — “A trademark must not be altered or amended in any way.” |
| `vagrant.svg` | Vagrant | [Pinned SVG](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/vagrant.svg), from [recorded first-party source](https://www.hashicorp.com/brand); retrieved 2026-12-08, source SHA-256 `9bde1c213070effa1f4c613c5c10335f9a4bdf2972898c112b518f04e98c1f34`; fitted 24 × 24 coverage mask; mask SHA-256 `5cb75551662a6a351d336687520d4d937d3493eea56acace3ff58a13d3412130` | CC0 1.0 Universal; https://creativecommons.org/publicdomain/zero/1.0/ Policy `silent`: no separate policy found |
| `biome.svg` | Biome | [Pinned SVG](https://raw.githubusercontent.com/biomejs/resources/8829f6bb708d202ea6e796a0077503a0a35552ff/svg/icon-light-mono-transparent.svg); retrieved 2026-12-08, source SHA-256 `c6dee3e09bae7e9eefaf82a9a35a2f4af07423cd3c1c3b7b7026dbdf24f66a42`; fitted 24 × 24 coverage mask; mask SHA-256 `c252045d0f78329f2c8bf4f43ce6250577f9ae11300b36695d6789a15c626ba5` | CC BY-SA 4.0 Policy `permits`: [upstream record](https://raw.githubusercontent.com/biomejs/resources/8829f6bb708d202ea6e796a0077503a0a35552ff/LICENSE.md) — “Biome by Alexandru-Ștefan Gârleanu, Biome Core Contributors and Maintainers is licensed under Attribution-ShareAlike 4.0 International” |
| `d2.svg` | D2 | [Pinned SVG](https://d2lang.com/img/d2_graphic.svg); retrieved 2026-12-08, source SHA-256 `2c58ea242ca14d147e150554e124af25194c9281587c0cb5ce5477adfe3717d6`; fitted 24 × 24 coverage mask after source-vector extraction (`d2-glyph`); mask SHA-256 `2a507b8680982a0bfce68dda9f9904a61bedaeb0591851df2e222b8e15676a4f` | No separate artwork licence verified. Policy `silent`: no separate policy found |
| `postgres.svg` | PostgreSQL | [Pinned SVG](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/postgresql.svg), from [recorded first-party source](https://wiki.postgresql.org/wiki/Logo); retrieved 2026-12-08, source SHA-256 `c8ccadbd88c9312c2ad3734c4861b31d3485ce179ee91d64793143f83cfa745c`; fitted 24 × 24 coverage mask; mask SHA-256 `33db75745572ff559b4e49ec8d78cc3eacc0c3b5cceeca798e53479c00349ae7` | CC0 1.0 Universal; https://creativecommons.org/publicdomain/zero/1.0/ Policy `silent`: no separate policy found |
| `prime-agent.svg` | Prime Agent | [Pinned SVG](https://primeintellect.ai/backgrounds/refactor/logo.svg), from [recorded first-party source](https://primeintellect.ai/); retrieved 2026-12-08, source SHA-256 `d92b0b6ab7e68f3027726263ea070b774150fbdca7bd6e49a36d2a279c30faca`; fitted 24 × 24 coverage mask (`--drop path:0 --drop path:1 --drop path:2 --drop path:3 --drop path:4 --drop path:5 --drop path:6 --drop path:7 --drop path:8 --drop path:9 --drop path:10 --drop path:11 --drop path:12 --drop path:13 --keep-fill white`); mask SHA-256 `75ed3f2973ae187b9fcd09b8ce3b35a56fa8e8c81ff086ce98903cf92aa37a88` | No separate artwork licence or reuse terms found on the vendor site; the source is retained unaltered as a mask input, with the corporate symbol used as a monochrome mask. Policy `silent`: [upstream record](https://primeintellect.ai/) |
| `but.svg` | GitButler | [Pinned SVG](https://gitbutler.com/favicon/favicon.svg); retrieved 2026-12-08, source SHA-256 `c6d5b8a1c2c40d7899038d6a25c37236b94799a59eea83e39edd1c38cf682147`; fitted 24 × 24 coverage mask after source-vector extraction (`gitbutler-glyph`); mask SHA-256 `ebdf33967c410792a2c445bc4e85d3d0248f521f15a29bc5e5e979e621861caa` | No separate artwork licence verified. Policy `silent`: no separate policy found |
| `fx.svg` | fx | [Pinned SVG](https://fx.wtf/img/logo.svg); retrieved 2026-12-08, source SHA-256 `3bec56f45db468da62ee19061d2c66f82e20ce82cc9838eb47f3e0776e4369c0`; fitted 24 × 24 coverage mask (`--keep-fill url(#linearGradient-1) --keep-fill url(#linearGradient-2) --keep-fill #000000`); mask SHA-256 `25699aaf576038029273d8f88f307b3d6946458a7f512f1f83c7250dc4dab6a3` | No separate artwork licence verified. Policy `silent`: no separate policy found |
| `crystal.svg` | Crystal | [Pinned SVG](https://crystal-lang.org/assets/media/crystal_icon.svg); retrieved 2026-12-08, source SHA-256 `cbc0e555656985f6c2856b95384e6161fe43c77a3ec1b553564813192122d501`; fitted 24 × 24 coverage mask; mask SHA-256 `aea31607a6f636ea0ef1814e54ae3a56af2c35439257d4ed2d39634d62e19c80` | No separate artwork licence verified. Policy `silent`: [upstream record](https://crystal-lang.org/media/) |
| `eleventy.svg` | Eleventy | [Pinned SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/eleventy.svg), from [recorded first-party source](https://www.11ty.dev); retrieved 2026-12-08, source SHA-256 `e7c58313ebf7537ab9407d0088c7aef83e58977e8e569d000b61b9f6c4910fd9`; fitted 24 × 24 coverage mask; mask SHA-256 `6bfcfafe8542ba6bebc5d507871da5e9661c187ff9db75e61f633a8292339017` | Simple Icons collection CC0-1.0; underlying artwork licence not established. Policy `silent`: no separate policy found |
| `gradle.svg` | Gradle | [Pinned SVG](https://gradle.org/assets/icon/safari-pinned-tab.svg); retrieved 2026-12-08, source SHA-256 `a53799367ce6970d365b400da901d92a0d00f021ecb8c764afba2a8bbe6429d1`; fitted 24 × 24 coverage mask; mask SHA-256 `0261bce5e79132ca7771bd137e94c319a54fb889fff9bccc2ad4185971ee231a` | No separate artwork licence verified. Policy `restricted`: [upstream record](https://gradle.com/brand/) — “All permitted use of the Gradle Marks must respect our brand guidelines and comply with the Gradle Technologies Trademark Usage Guidelines and our Terms of Use.” |
| `vitepress.svg` | VitePress | [Pinned SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/vitepress.svg), from [recorded first-party source](https://github.com/vuejs/vitepress/blob/f7aef3ca23dae39e226c85d7bb2579dbf7c758f3/art/vitepress-logo-mini.svg); retrieved 2026-12-08, source SHA-256 `341f56fd58e8e2a42db9f99029355adc349ea8bcaf1ffc09cda60ebd9715145b`; fitted 24 × 24 coverage mask; mask SHA-256 `dd8c4abf262473fee8112437e0758ae0a75a31501c3790cb44727d8fa17e478e` | Simple Icons collection CC0-1.0; underlying artwork licence not established. Policy `silent`: no separate policy found |
| `nix.svg` | Nix | [Pinned SVG](https://brand.nixos.org/logos/nixos-logomark-black-flat-minimal.svg); retrieved 2026-12-08, source SHA-256 `2ebb51159aee9113ad498ef8bf9c7a4aad8ec6434d4ca26f3e29033c15c229bc`; fitted 24 × 24 coverage mask; mask SHA-256 `e547cc81ea7287fb07ec281d1cb3a750833ad9f80cf1e6254d57243788b91aa0` | CC-BY-4.0 as recorded by Simple Icons for the same official black Nix snowflake. No separate licence statement located for the exact older colour SVG. Policy `silent`: [upstream record](https://brand.nixos.org/documents/nixos-branding-guide.pdf) |
| `vitest.svg` | Vitest | [Pinned SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/vitest.svg), from [recorded first-party source](https://github.com/voidzero-dev/community-design-resources/blob/55902097229cf01cf2a4ceb376f992f5cf306756/brand-assets/vitest/vitest-icon-color-bracketless.svg); retrieved 2026-12-08, source SHA-256 `216ef31fa83484d7c42fa9caae00a857d3756cb6158516dd395799f2b6631d5c`; fitted 24 × 24 coverage mask; mask SHA-256 `8fadb226a001866f36168c24a6ec3d459531b7b82b7938fbba206f1593d6acb8` | CC BY-NC-SA 4.0 Policy `restricted`: [upstream record](https://raw.githubusercontent.com/voidzero-dev/community-design-resources/6395a5db8e726625f36483d1cd64f6dcd210d3c5/LICENSE) — “All assets in this repository are licensed under CC BY-NC-SA 4.0 and may not be used for commercial purposes, promotional activities, endorsement, or to imply partnership or affiliation without explicit permission.” |
| `coder.svg` | Coder | [Pinned SVG](https://raw.githubusercontent.com/coder/coder/e5db9547f2250a452f905aaa57326b289987aadd/site/static/favicons/favicon-light.svg); retrieved 2026-12-08, source SHA-256 `b42dae242f840fc847a3d3176066eb5bc2f1f2958755e63a90d1c8b0732b1718`; fitted 24 × 24 coverage mask; mask SHA-256 `482017fd87de4f954c7b48bd6c0b6e15b96a94155b19edfdc53c104051c91417` | No artwork-specific licence verified. Policy `silent`: [upstream record](https://coder.com/brand) |
| `nomad.svg` | Nomad | [Pinned SVG](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/nomad.svg), from [recorded first-party source](https://www.hashicorp.com/brand); retrieved 2026-12-08, source SHA-256 `9548e6b360c413c480ea938c000fb7750a0f640dd4f33315dac76e5c2322c340`; fitted 24 × 24 coverage mask; mask SHA-256 `e2b085a54f0ea1b92c2b4317870bbbbe3274f31ee73778b137d869d1d8cbdea3` | No icon-specific licence recorded in Simple Icons metadata; Simple Icons is CC0 but warns individual icons may not be. Policy `silent`: [upstream record](https://www.hashicorp.com/brand) |
| `vercel.svg` | Vercel | [Pinned SVG](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/vercel.svg), from [recorded first-party source](https://vercel.com/geist/brands); retrieved 2026-12-08, source SHA-256 `57f1e4135486c566e9878fddd259f7f6bf8ec43f31e7e6e38a36d9e814a1c0e0`; fitted 24 × 24 coverage mask; mask SHA-256 `b7a975a0ccc3fec899ee4ef6aaa58702d3b9f703395c59988c2cc9bfc114f28b` | CC0 1.0 Universal; https://creativecommons.org/publicdomain/zero/1.0/ Policy `silent`: no separate policy found |
| `skaffold.svg` | Skaffold | [Pinned SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/skaffold.svg), from [recorded first-party source](https://github.com/GoogleContainerTools/skaffold/blob/9376dc047aded2adb188f599267fbb829a327dfd/logo/skaffold.eps); retrieved 2026-12-08, source SHA-256 `e63c7aff9b0144a634c8dc4d20852987b1324a6c4df8efcdacb6a53b6917e952`; fitted 24 × 24 coverage mask; mask SHA-256 `a5dd7bfbccaf7493aee4bca095630c96092521bd039a7ccc5ee509034d9857ca` | No artwork-specific licence recorded. Policy `silent`: no separate policy found |
| `packer.svg` | Packer | [Pinned SVG](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/packer.svg), from [recorded first-party source](https://www.hashicorp.com/brand); retrieved 2026-12-08, source SHA-256 `1abe4d36bbe170e3b37eda59064112ba0633e1a07b60d6842673e2ca34f6dde4`; fitted 24 × 24 coverage mask; mask SHA-256 `6995afc38d6183c4561c6fa549265c2cc155ca18450e207deb6b70874bef3b84` | CC0 1.0 Universal; https://creativecommons.org/publicdomain/zero/1.0/ Policy `silent`: no separate policy found |
| `e2b.svg` | E2B | [Pinned SVG](https://mintcdn.com/e2b/uddn8UjXXXb9b3Jk/favicon.svg?fit=max&auto=format&n=uddn8UjXXXb9b3Jk&q=85&s=037067ab6ac074ce67e56be6f6d7c6ba); retrieved 2026-12-08, source SHA-256 `b2d565a240bb875f5e8fb29a210178028eae62dd0018366fdb975068e79add10`; fitted 24 × 24 coverage mask (`--keep-fill #ffffff`); mask SHA-256 `c1be62d0efa23983ae525106204d18736d651b0865ad20272560bae336cd92cb` | No separate artwork licence verified. Policy `silent`: no separate policy found |
| `pytest.svg` | pytest | [Pinned SVG](https://raw.githubusercontent.com/pytest-dev/design/7d3f9708bf9ad727d67bcf303d70587f009a1e58/pytest_logo/pytest_logo_notext.svg); retrieved 2026-12-08, source SHA-256 `af9d2cb201a935edb3ddfa9dbc9ebf244d035dfffceb1e45678fdad32403e1b6`; fitted 24 × 24 coverage mask; mask SHA-256 `65a516d26f8de6926e9be2d6c7fb3ff4b35e6cc9ede4443d1f07dd0cf987df0e` | CC BY-SA 4.0 Policy `permits`: [upstream record](https://raw.githubusercontent.com/pytest-dev/design/7d3f9708bf9ad727d67bcf303d70587f009a1e58/LICENSE) — “This work is licensed under the Creative Commons Attribution-ShareAlike 4.0 International License.” |
| `omnigent.svg` | Omnigent | [Pinned SVG](https://raw.githubusercontent.com/omnigent-ai/omnigent/9ddda6866f6ebb8977fe2d1f366c1c8256b9192f/docs/images/omnigent-logo.svg); retrieved 2026-12-08, source SHA-256 `ba05b826766c5deab89ddfcc4f16d09cb83fedbee554b52671e35c89c8f9d9fb`; fitted 24 × 24 coverage mask (`--keep-fill #f53b9d`); mask SHA-256 `abbec6eaae122acf68da5ee7e27bf5e89df7b1bedcb3c92b89dd763386a25b35` | No separate artwork licence verified. Policy `silent`: no separate policy found |
| `dart.svg` | Dart | [Pinned SVG](https://raw.githubusercontent.com/simple-icons/simple-icons/16.40.0/icons/dart.svg), from [recorded first-party source](https://github.com/dart-lang/site-shared/tree/18458ff440afd3d06f04e5cb871c4c5eda29c9d5/src/_assets/image/dart/logo); retrieved 2026-12-08, source SHA-256 `e02868488ff4ac8e8b22440c6b021e6539f9df21271e0ffb8a7bf92ada0126bb`; fitted 24 × 24 coverage mask; mask SHA-256 `bf4f6d3633fafbfb2098003dc90ec7c4dbed4f673ad9db56f81e3b178a3cd952` | CC0-1.0 per Simple Icons package licence, subject to its explicit reservation of trademark rights. Policy `restricted`: [upstream record](https://dart.dev/brand) — “Don't alter, distort, or modify the Dart trademarks in any way.” |
| `kak.svg` | Kakoune | [Pinned SVG](https://kakoune.org/img/kakoune_logo.svg); retrieved 2026-12-08, source SHA-256 `2718481268e21ab8ac69aac0d6c5f501fccd8c73489bdc63c8fb3f9c6d6e2ff5`; fitted 24 × 24 coverage mask after source-vector extraction (`kakoune-letter`); mask SHA-256 `4dafe8bffdbcbc083077b715891587027cc74e7949241ca74515be5edb42f3e5` | No separate artwork licence verified. Policy `silent`: no separate policy found |
| `polar.svg` | Polar CLI | [Pinned package](https://polar.sh/assets/brand/polar_brand.zip) → `Polar Brand/Logomark/logomark_black.svg`; retrieved 2026-12-08, source SHA-256 `053708ce5b8565f4bedcb801b17604585b56abcceadc496c8e2cbcaf2cd15df5`; fitted 24 × 24 coverage mask after source-vector extraction (`polar-circle`); mask SHA-256 `9ed78028808ad0e55d7e9b10ea2bfcc71fb05664235513686855714ac8597d18` | No separate artwork licence verified. Policy `silent`: [upstream record](https://polar.sh/brand) |
| `hunk.svg` | Hunk | [Pinned SVG](https://raw.githubusercontent.com/modem-dev/hunk/768a02a5cf31fb1e747909e76b223b11691f25c9/website/public/brand/logo-mark.svg); retrieved 2026-12-08, source SHA-256 `a1405f40cf23ff4b4c1d1fb056ebd7b32695c00781b41d84fd2f7d5402edf294`; fitted 24 × 24 coverage mask; mask SHA-256 `e13fada791c752b11a573ff7ad0e4e76face5f45da907d935fc763612ae12263` | No separate artwork licence verified. Policy `silent`: no separate policy found |
| `pdm.svg` | PDM | [Pinned SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/pdm.svg), from [recorded first-party source](https://github.com/pdm-project/pdm/blob/68abaae63e8d8fc8eb0c101285fd7dcb5cd9798a/docs/docs/assets/logo.svg); retrieved 2026-12-08, source SHA-256 `be24a6db93fb3186914c84439c7c23dd4dd1f6d6f1db4625ba342a0015e09bc2`; fitted 24 × 24 coverage mask; mask SHA-256 `e8a967e8f359330cb4957ac7b823a3a7a8a616fd09a0a05636c462c83eb87c64` | Simple Icons collection CC0-1.0; underlying artwork licence not established. Policy `silent`: no separate policy found |
| `mariadb.svg` | MariaDB client | [Pinned SVG](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/mariadb.svg), from [recorded first-party source](https://mariadb.com/about-us/logos/); retrieved 2026-12-08, source SHA-256 `477435746bb2024048c7b71529f615fb70d7e679618f37bac49f78fd07e67dfe`; fitted 24 × 24 coverage mask; mask SHA-256 `55782eb010ea816686e5a828a1061665096ff53cbf0b3046b6bcd33299a5486a` | Simple Icons package CC0 1.0; icon-level licence not stated in local metadata. https://github.com/simple-icons/simple-icons/blob/16.40.0/LICENSE.md Policy `restricted`: [upstream record](https://mariadb.com/about-us/logos/) — “Do not change the color of the MariaDB logo, only use the versions provided on this page.” |
| `kimi.svg` | Kimi Code | [Pinned SVG](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/kimi.svg), from [recorded first-party source](https://moonshotai.github.io/Branding-Guide); retrieved 2026-12-08, source SHA-256 `01fb4be70032974e2c9a4f2af9688ea505ad7d996de8866cea0844c4b0581091`; fitted 24 × 24 coverage mask; mask SHA-256 `987d6b43cc54ea3ff166d117299808265086cca379d4183707ba10172f80ca4a` | CC0-1.0 (Simple Icons 16.40.0; package LICENSE.md) Policy `silent`: no separate policy found |
| `chef.svg` | Chef Infra Client | [Pinned SVG](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/chef.svg), from [recorded first-party source](https://www.chef.io); retrieved 2026-12-08, source SHA-256 `f80190dd7c3a78d0139914ec8fc625475cad884d54099002e1d95d7bf9bba15e`; fitted 24 × 24 coverage mask; mask SHA-256 `fbbcf92f7e6b1da3b498c13da31f975ddec82951b57a7b5d9ff20936c03d4967` | Simple Icons package CC0 1.0; icon-level licence not stated in local metadata. https://github.com/simple-icons/simple-icons/blob/16.40.0/LICENSE.md Policy `silent`: [upstream record](https://www.chef.io) |
| `pixi.svg` | Pixi | [Pinned SVG](https://raw.githubusercontent.com/prefix-dev/pixi/e6f3246d15640a9c2526e05be2d5792ad2473011/docs/assets/pixi-logo.svg); retrieved 2026-12-08, source SHA-256 `df29faeed127a19abacb68fdb8b89d4e0d133d7b7ed945afb1a6cf05c4966aa0`; fitted 24 × 24 coverage mask after source-vector extraction (`pixi-clip`); mask SHA-256 `a1d7edf892bf08eb40b85741ca3b6b42cfeaffe7161c352780c62ed9f55e24e4` | No separate artwork licence verified. Policy `silent`: no separate policy found |
| `puppet.svg` | Puppet | [Pinned SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/puppet.svg), from [recorded first-party source](https://puppet.com/company/press-room/); retrieved 2026-12-08, source SHA-256 `ca720ac1b1286841308bf9f445b8f379aa54c7be1507d65210fa28cfd491686c`; fitted 24 × 24 coverage mask; mask SHA-256 `13f93cf23b2d76be9d46ad1356e121d0435ac54cb26e270bc7a175b7c86435bd` | No artwork-specific licence recorded. Policy `silent`: no separate policy found |
| `sanity.svg` | Sanity CLI | [Pinned SVG](https://www.sanity.io/_astro/sanity-symbol.Dxy7bqHT.svg); retrieved 2026-12-08, source SHA-256 `ee486a3c0690d343de9a94f49a2898f5eb051e8891a74667a727afef2f1aba2c`; fitted 24 × 24 coverage mask; mask SHA-256 `5270b5db29fd91ecc2576e8fb9dd5e05b1636b6fb3c8f7a54564400a5fbde0de` | No separate artwork licence verified. Policy `silent`: no separate policy found |
| `mistral-vibe.svg` | Mistral Vibe | [Pinned SVG](https://raw.githubusercontent.com/mistralai/mistral-vibe/0634fdb8368ad71b1f52597c2ad82339f5163d87/distribution/zed/icons/mistral_vibe.svg); retrieved 2026-12-08, source SHA-256 `7c0e3122d2be9fc603c4e37956033f13bc8391da7d163e3ffc91ad80a59f40f9`; fitted 24 × 24 coverage mask; mask SHA-256 `934a58d25070dd44ea8ca6fa1a6f5264987d2a50378bf04f627c0515d95be25e` | Repository Apache-2.0; no artwork-specific trademark grant found. Policy `silent`: no separate policy found |
| `cloudflare.svg` | Wrangler | [Pinned SVG](https://raw.githubusercontent.com/simple-icons/simple-icons/16.40.0/icons/cloudflare.svg), from [recorded first-party source](https://www.cloudflare.com/logo/); retrieved 2026-12-08, source SHA-256 `408096d99907fd99e0863cb5d73f77a72537c6a85fd8d5e2704178a83a891f08`; fitted 24 × 24 coverage mask; mask SHA-256 `ce853fb55e1b6f5d12c6967c19fa7e37164c68118f57c48ac742f7acec8632e3` | No Simple Icons artwork licence recorded. Policy `restricted`: [upstream record](https://www.cloudflare.com/trademark/) — “You may not modify Cloudflare trademarks, abbreviate them, or combine them with any other symbols, words, or images.” |
| `waypoint.svg` | HashiCorp Waypoint | [Pinned SVG](https://raw.githubusercontent.com/hashicorp/waypoint/b81cf848b44f57b95cb2e9766839582cc625d9c2/ui/public/images/brand.svg); retrieved 2026-12-08, source SHA-256 `179475fe59db800fa0b8667c87a932373a88ebe82d7755638ff7ac94bc34b4b4`; fitted 24 × 24 coverage mask; mask SHA-256 `f2bdf5099f895e2b2c49ee3101cc8c99cf6cb7c2987d05fd18917065cf201563` | No separate artwork licence verified. Policy `silent`: no separate policy found |
| `azure.svg` | Azure CLI | [Pinned SVG](https://raw.githubusercontent.com/MicrosoftDocs/azure-docs/9c699e39ec2a57112d22fbfac8aa6b2ac46b9fb2/articles/media/index/azure.svg); retrieved 2026-12-08, source SHA-256 `56c8e1d2e51b07a8e7b15b173dee7f98ebe21f0dd8fd92d659d36ca9b635a8a1`; fitted 24 × 24 coverage mask (`--keep-fill url(#b8ab31df-ed65-44c4-8984-fab937870017) --keep-fill #0078d4 --keep-fill url(#f6031adc-0aeb-4052-aa16-2c8917aabe6a) --keep-fill url(#a2489f1c-8a1a-4551-9eb6-6aa1c87c3280)`); mask SHA-256 `b3e848d0f7aa27bce7671d62e1dbc25461c6bc1d77d2a4c458dd446d2ecacec1` | No separate artwork licence verified. Policy `restricted`: [upstream record](https://www.microsoft.com/en-us/legal/intellectualproperty/trademarks) — “Don’t use Microsoft’s Brand Assets in the name of your business, product, service, app, domain name, social media account, other offering, or business indicator.” |
| `buck2.svg` | Buck2 | [Pinned SVG](https://buck2.build/img/logo.svg); retrieved 2026-12-08, source SHA-256 `00c19095a4485d831cf90834ee4b521627b271617428f33cbb383168131e547d`; fitted 24 × 24 coverage mask (`--keep-fill url(#linearGradient248) --keep-fill url(#linearGradient268) --keep-fill url(#linearGradient288)`); mask SHA-256 `d1e442cf665fb5582805011282ec1596952f49f2f61fa7f85c1753154423b004` | No separate artwork licence verified. Policy `silent`: no separate policy found |
| `kiro.svg` | Kiro CLI | [Pinned SVG](https://kiro.dev/icon.svg?fe599162bb293ea0); retrieved 2026-12-08, source SHA-256 `774cbc1c7ecec8c935a6091595583d7a92fc8289d6f1db3f071c0f50c61c369f`; fitted 24 × 24 coverage mask after source-vector extraction (`kiro-ghost`); mask SHA-256 `fa0baf78a10693e5446d8f51c7e1da5ae53d45834761451923465d4f5ca594d5` | No separate artwork licence verified. Policy `silent`: no separate policy found |
| `moon.svg` | moon | [Pinned SVG](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/moonrepo.svg), from [recorded first-party source](https://moonrepo.dev/); retrieved 2026-12-08, source SHA-256 `96a0cef3147bdded991ae9685288722d3b9495bd80c028c4116b958c725cd4e2`; fitted 24 × 24 coverage mask; mask SHA-256 `8fd6ca740fc0957597629ac3e8f4b2951cea3c3080b84b75e6a54a1bbf994097` | No icon-specific licence recorded in Simple Icons metadata; Simple Icons is CC0 but warns individual icons may not be. Policy `silent`: no separate policy found |
| `boundary.svg` | Boundary | [Pinned SVG](https://raw.githubusercontent.com/hashicorp/boundary-ui/25d78b2fc52929fae7dcdc08def5752781fc42ef/addons/core/public/logo-app.svg); retrieved 2026-12-08, source SHA-256 `8dd5843d98b9096130d1483f3da70758d10a5fe91bcd9609a9d3f60e41c8ffb2`; fitted 24 × 24 coverage mask (`--keep-fill #f04e54`); mask SHA-256 `05453d7acbe7406163899515541698de45aad741e94943f0e8733078c457d69b` | No separate artwork licence verified. Policy `silent`: [upstream record](https://www.hashicorp.com/brand) |
| `nextflow.svg` | Nextflow | [Pinned SVG](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/nextflow.svg), from [recorded first-party source](https://github.com/seqeralabs/logos/blob/a8d4906b8fa7359541e520882f93a4bf029af44c/nextflow/nextflow_icon_color.svg); retrieved 2026-12-08, source SHA-256 `4e6308841791163c07cc76d4c4ca046334a78de581f1698cad0ab65c57be50e2`; fitted 24 × 24 coverage mask; mask SHA-256 `a149c34676c000425d9bbb06fe6440f521b471e9d77bf4e5de2261a51d94bd88` | No icon-specific licence recorded in Simple Icons metadata; Simple Icons is CC0 but warns individual icons may not be. Policy `silent`: no separate policy found |
| `dotnet.svg` | .NET | [Pinned SVG](https://raw.githubusercontent.com/simple-icons/simple-icons/16.40.0/icons/dotnet.svg), from [recorded first-party source](https://github.com/dotnet/brand/blob/c7d0f51b8ec59531332d05fb27a5b758a7a3d689/logo/dotnet-logo.svg); retrieved 2026-12-08, source SHA-256 `3b7e1243fb2389116b0a5237c9f07e82f6d2eb18ee40bd232f28abccd7956993`; fitted 24 × 24 coverage mask; mask SHA-256 `b5785f47e803d8008bbbe455a96cb9450420089c65f1b64d76ca6a33cb390782` | CC0-1.0 per Simple Icons package licence, subject to its explicit reservation of trademark rights. Policy `silent`: [upstream record](https://github.com/dotnet/brand/blob/c7d0f51b8ec59531332d05fb27a5b758a7a3d689/dotnet-styleGuide-2024.pdf) |
| `ember.svg` | Ember CLI | [Pinned SVG](https://raw.githubusercontent.com/ember-learn/ember-website/59e6c2baa4323659d65d9e635e2c505af9d41ec8/public/images/brand/ember-e-circle-icon-1c-on-light-bg.svg); retrieved 2026-12-08, source SHA-256 `84cf55b811c3454177d3328bbcde36d8586b10618d044dd05a00f9248ecb18e9`; fitted 24 × 24 coverage mask; mask SHA-256 `70f091ed5ed4d3a23203b62118b4b6c42ca4ff94d2377a22124d1a5f70ad7993` | No artwork-specific licence recorded. Policy `restricted`: [upstream record](https://emberjs.com/logos/) — “They may not be manipulated in any way, and may never be incorporated into other logos.” |
| `pack.svg` | Cloud Native Buildpacks | [Pinned SVG](https://raw.githubusercontent.com/cncf/artwork/99e5ecd550bc065e5af27e55e9e64652ad6f6111/projects/buildpacks/icon/black/buildpacks-icon-black.svg); retrieved 2026-12-08, source SHA-256 `c1b2404c78bf2303e9388ca62b01c5ae40817ba8a6911bc496444da500682eae`; fitted 24 × 24 coverage mask after source-vector extraction (`pack-outlines`); mask SHA-256 `c50354b1fa97fa8f65509bb0d12d2b647ed12f1c48f1b6c7c47cc75ef655cb5a` | No separate artwork licence verified. Policy `restricted`: [upstream record](https://www.linuxfoundation.org/legal/trademark-usage) — “Do not use logos or names of The Linux Foundation in any commercial or marketing context other than as expressly permitted in this policy unless you have obtained explicit written permission from The Linux Foundation to do so.” |
| `minimax-code.svg` | MiniMax Code | [Pinned SVG](https://raw.githubusercontent.com/MiniMax-AI/MiniMax-01/57cf223b177e99636c7711a0f179e9fdc9c38e8a/figures/minimax.svg); retrieved 2026-12-08, source SHA-256 `1de341543d54099467e1c786020fe003b3a5edaf84151f31798f3e432fba9e6b`; fitted 24 × 24 coverage mask; mask SHA-256 `ec1f91fc375d2efa19b078ef5cbe702240706672227e49b3573165f2023a3aa8` | No artwork-specific licence established for the MiniMax vendor drawing. MiniMax Code’s separate MIT software licence is not an artwork grant. Policy `silent`: no separate policy found |
| `stripe.svg` | Stripe CLI | [Pinned SVG](https://images.stripeassets.com/fzn2n1nzq965/1hgcBNd12BfT9VLgbId7By/01d91920114b124fb4cf6d448f9f06eb/favicon.svg); retrieved 2026-12-08, source SHA-256 `7253e3eb4657773723a696a1f4ad9c8f62794191b9f09c1359db74a51d2d3ae5`; fitted 24 × 24 coverage mask after source-vector extraction (`stripe-glyph`); mask SHA-256 `88c1b7e04be6f49e3600c1a7e404a2df4b4cb529c74658dc1244f932420d7418` | No separate artwork licence verified. Policy `restricted`: [upstream record](https://stripe.com/newsroom/information) — “All Stripe trademarks, logos, or other brand elements are subject to Stripe’s Marks Usage Agreement.” |
| `netlify.svg` | Netlify CLI | [Pinned SVG](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/netlify.svg), from [recorded first-party source](https://www.netlify.com/about/#brand-assets); retrieved 2026-12-08, source SHA-256 `7f0bc6460c128d132d0d2d6c2dc2d618c0616d951de3bcb41a9aa388eb23c428`; fitted 24 × 24 coverage mask; mask SHA-256 `840f89a5a494a8f439a6a6ef243e157151a481847db159f91360de65163a4ae5` | No icon-specific licence recorded in Simple Icons metadata; Simple Icons is CC0 but warns individual icons may not be. Policy `restricted`: [upstream record](https://www.netlify.com/about/#brand-assets) — “Please do not modify or change the resources.” |
| `proto.svg` | Proto | [Pinned SVG](https://moonrepo.dev/img/favicon.svg); retrieved 2026-12-08, source SHA-256 `ef2868c6c03fecf1dfa43db40546ea1829a44c57f625608d71ebe9b9610f0426`; fitted 24 × 24 coverage mask; mask SHA-256 `4ff3963d4e397fda9173978663b3b42d73b864944f174504567ca121ecb74d60` | No separate artwork licence verified. Policy `silent`: no separate policy found |
| `r.svg` | R | [Pinned SVG](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/r.svg), from [recorded first-party source](https://www.r-project.org/logo/); retrieved 2026-12-08, source SHA-256 `3f2e47349d136c4a75cf081318b72c08ecf816c70c99d08a694a43ed5e10bf81`; fitted 24 × 24 coverage mask; mask SHA-256 `04395057045345e4bc9dd043ba2e5c2a2cb0da4f53c54cdf576d9060296d349c` | CC BY-SA 4.0 (upstream also offers GPL-2/GPL-3; use the CC option) Policy `permits`: [upstream record](https://www.r-project.org/logo/) — “You can distribute the logo under the terms of the Creative Commons Attribution-ShareAlike 4.0 International license (CC-BY-SA 4.0) or (at your option) the GNU General Public License version 2 (GPL‑2) or version 3 (GPL‑3).” |
| `buildkite.svg` | Buildkite Agent | [Pinned SVG](https://raw.githubusercontent.com/simple-icons/simple-icons/16.40.0/icons/buildkite.svg), from [recorded first-party source](https://buildkite.com/brand-assets); retrieved 2026-12-08, source SHA-256 `32d45e2a770e5198bd0b12da30a43c3f560a54dd182a970fb32949e91f807a3f`; fitted 24 × 24 coverage mask; mask SHA-256 `837dfe6f45fb28345e754d7fd4217a4f28d6ba67ffda4802579ec0a0c0459355` | No Simple Icons artwork licence recorded. Policy `silent`: [upstream record](https://buildkite.com/brand-assets) |
| `vtcode.svg` | VT Code | [Pinned SVG](https://raw.githubusercontent.com/vinhnx/VTCode/c70e7f3703e51eae87014817f2daa86fd68828ed/resources/icons/vtcode-mono.svg); retrieved 2026-12-08, source SHA-256 `746b0d0b0e4bddb0dbe8a064bd44ba03c7efbc271b44d11d1952fc00a68968f6`; fitted 24 × 24 coverage mask after expanding geometric strokes to filled outlines; mask SHA-256 `ecfcc2f712d25fe9635fa927d1793913d816d90fb0bf43dc4ac738fb700b0916` | Apache License, Version 2.0 (repository). Upstream documents this specific mono asset for program registries. Policy `silent`: [upstream record](https://github.com/vinhnx/VTCode/blob/c70e7f3703e51eae87014817f2daa86fd68828ed/LICENSE) — “Copyright 2025 Vinh Nguyen” |
| `heroku.svg` | Heroku CLI | [Pinned SVG](https://www.herokucdn.com/favicons/icon.svg); retrieved 2026-12-08, source SHA-256 `cb7c7f97efd48d8d6f1db1d98c9dedab541478bc633f16d972c55661dbb5fc8d`; fitted 24 × 24 coverage mask (`--fill-rule evenodd`); mask SHA-256 `975b712e4e3ffec317591728c8dec7dac3d8cb0d89f88b9a3a55eed67b70baf2` | No separate artwork licence verified. Policy `restricted`: [upstream record](https://brand.heroku.com/) — “The Heroku brand name is trademarked, so please handle it with care.” |
| `shopify.svg` | Shopify | [Pinned SVG](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/shopify.svg), from [recorded first-party source](https://www.shopify.com/brand-assets); retrieved 2026-12-08, source SHA-256 `a5ea31f53511bb0b3663cb73ff96eaa8d0451fe9cad586625adfc02b729e4d4d`; fitted 24 × 24 coverage mask; mask SHA-256 `3b80dd304297f0ad8c3a8203efd751503ab155412d92e1a1c74ff0e83f3dd81a` | CC0 1.0 Universal; https://creativecommons.org/publicdomain/zero/1.0/ Policy `restricted`: [upstream record](https://www.shopify.com/brand-assets) — “To maintain the visual integrity of our logo, don't scale it below 80 pixels or 28 millimeters wide.” |
| `planetscale.svg` | PlanetScale | [Pinned SVG](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/planetscale.svg), from [recorded first-party source](https://planetscale.com); retrieved 2026-12-08, source SHA-256 `ab0f55fdb46c4495ee5528752bf23333479bf200d4af2347215849155ee2c6b8`; fitted 24 × 24 coverage mask; mask SHA-256 `4f815ba5582c3ef5eb70edde67bc1a1fe3425b8b3220437ce9cb61659d7d27f7` | CC0 1.0 Universal; https://creativecommons.org/publicdomain/zero/1.0/ Policy `silent`: no separate policy found |
| `junie.svg` | Junie | [Pinned package](https://downloads.marketplace.jetbrains.com/files/26104/1223531/ej-263.2144.30.zip) → `ej/lib/ej-263.2144.30.jar` → `META-INF/pluginIcon.svg`, from [recorded first-party source](https://plugins.jetbrains.com/plugin/26104-junie); retrieved 2026-12-08, source SHA-256 `d04381cb4a88bb9579065a4d241a069c923067dbc0b51070da46d15a982deb6d`; fitted 24 × 24 coverage mask; mask SHA-256 `17d5da3b3aa907afe79cda5a45188c804fbfc2f5b90b312059a2c2a4acdd616c` | JetBrains Junie proprietary marketplace distribution. No artwork-specific licence verified. Policy `silent`: [upstream record](https://www.jetbrains.com/company/brand/logos/) |
| `modal.svg` | Modal | [Pinned SVG](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/modal.svg), from [recorded first-party source](https://modal.com/); retrieved 2026-12-08, source SHA-256 `7759009735dbb2407c9ccc29a4fac0243a4bd545c65a8c39aaa7e56e357cd670`; fitted 24 × 24 coverage mask; mask SHA-256 `e9118ea395d20cf200800dd818a5ef68ae70040cf7caf0f5fe89d7ff861a0d6f` | No icon-specific licence recorded in Simple Icons metadata; Simple Icons is CC0 but warns individual icons may not be. Policy `silent`: no separate policy found |
| `proton-pass.svg` | Proton Pass CLI | [Pinned SVG](https://raw.githubusercontent.com/ProtonPass/pass-cli/cf3395e8b9acc7b865d1477d97dd752029a30f8a/docs/public/docs/assets/logo.svg); retrieved 2026-12-08, source SHA-256 `5d21d82614d299fe0fe4b0851c43f176a72553bc3d854d487bb5b259938c4de8`; fitted 24 × 24 coverage mask after source-vector extraction (`visible-paths`); mask SHA-256 `d1d121eba6411b0cdae933042dde917867b4cb111df350d1365f7b28e6e5e2c3` | No separate artwork licence verified. Policy `silent`: no separate policy found |
| `poolside.svg` | Poolside | [Pinned package](https://poolside.ai/brand/Poolside-logomark.zip) → `Poolside logomark/svg/solid/Poolside-logomark-solid-black.svg`; retrieved 2026-12-08, source SHA-256 `bfa1c82992ed6d2715c89aef62969568bf4a14fb7cb330373e25b626f01bfe52`; fitted 24 × 24 coverage mask; mask SHA-256 `86030b3c9b5af1b29507da7ed7037528b9da76ef98dc150628f6b5666cb23de5` | No separate artwork licence verified. Policy `silent`: no separate policy found |
| `mongosh.svg` | MongoDB Shell | [Pinned SVG](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/mongodb.svg), from [recorded first-party source](https://www.mongodb.com/pressroom); retrieved 2026-12-08, source SHA-256 `6698757ee85997e8167b2eacaff8395d6987954185488f2e90b88ef387fec6c7`; fitted 24 × 24 coverage mask; mask SHA-256 `a12d2852263c325d776a4a6f5e24a08df4a3576d81ee8e0c4f67f29f6eba05b5` | Simple Icons package CC0 1.0; icon-level licence not stated in local metadata. https://github.com/simple-icons/simple-icons/blob/16.40.0/LICENSE.md Policy `restricted`: [upstream record](https://www.mongodb.com/legal/trademark-usage-guidelines) — “You also may not edit, change, distort, recolor, or reconfigure our marks (including our leaf logo) – we like them how they are!” |
| `snowflake.svg` | Snowflake | [Pinned package](https://www.snowflake.com/wp-content/uploads/2021/04/Snowflake-Logo-Package.zip) → `Snowflake Logo/Digital/SVG/snowflake-bug-color-rgb.svg`; retrieved 2026-12-08, source SHA-256 `08eb48481059083e81844567b33e7c3266659d1bc06fa8df76c649b155a7dff3`; fitted 24 × 24 coverage mask; mask SHA-256 `0a37770e6c20906bccfe311f1781d81b2578e4a319f82033a820db5d7171fc78` | No separate artwork licence verified. Policy `restricted`: [upstream record](https://www.snowflake.com/brand-guidelines/) — “To make sure the logo is always clear and legible, there is a minimum size requirement.” |
| `autohand.svg` | Autohand Code | [Pinned SVG](https://github.com/autohandai/code-cli/blob/9516cb5f8b9767a3b5be722b1ac38021d9f96fe1/assets/autohand-mark.svg), from [recorded first-party source](https://github.com/autohandai/code-cli/tree/9516cb5f8b9767a3b5be722b1ac38021d9f96fe1); retrieved 2026-12-08, source SHA-256 `c0613f4ec66ad28797dc00e51e9ca238ecec6df10a7bf2c451f2de5d63ae17c1`; fitted 24 × 24 coverage mask after expanding geometric strokes to filled outlines; mask SHA-256 `25a2c40ecf6675f2b537d8b201e8f0f54e71d43902c92936ca0deedcf8b97acb` | Apache-2.0 repository licence; no separate mark licence identified. Policy `silent`: [upstream record](https://github.com/autohandai/code-cli/blob/9516cb5f8b9767a3b5be722b1ac38021d9f96fe1/LICENSE) — “Apache License, Version 2.0” |
| `depot.svg` | Depot | [Pinned SVG](https://depot.dev/favicon-light/favicon.svg); retrieved 2026-12-08, source SHA-256 `b32ee8a5089fb0928f52986a4a243f1e12200b54d32b3e58399e2235a98eb907`; fitted 24 × 24 coverage mask; mask SHA-256 `033a7d73606f743e3d30de8269a8968316707d2ff42110dd9dc54e2c89717187` | No separate artwork licence verified. Policy `silent`: no separate policy found |
| `datadog.svg` | Datadog CLI | [Pinned SVG](https://raw.githubusercontent.com/simple-icons/simple-icons/16.40.0/icons/datadog.svg), from [recorded first-party source](https://www.datadoghq.com/about/resources); retrieved 2026-12-08, source SHA-256 `2dae0a9ddf090ec01626d9d0f73b1740a70ad280de92e2c27136bc81151fd1ff`; fitted 24 × 24 coverage mask; mask SHA-256 `0bb32bee0f4d0f9b95e45a7156a5cf34af2fed56806772432736b784d39fa2c2` | CC0-1.0 per Simple Icons package licence, subject to its explicit reservation of trademark rights. Policy `silent`: [upstream record](https://www.datadoghq.com/about/resources/) |
| `render.svg` | Render CLI | [Pinned SVG](https://render.com/icon.svg); retrieved 2026-12-08, source SHA-256 `edf983d4be0aa14667c6b357e38eafd2789c21ddddea507a09ec999b858adb96`; fitted 24 × 24 coverage mask; mask SHA-256 `eb6fb9a8dd69e1f26e3ca7f2056d170e93b134ca504ab994975daca8552f80bb` | No separate artwork licence verified. Policy `silent`: no separate policy found |
| `droid.svg` | Factory Droid | [Pinned SVG](https://raw.githubusercontent.com/factory-ai/factory/ddd7d36e2577929ad1a2c1dc5b9ee04580325c3b/docs/favicon.svg); retrieved 2026-12-08, source SHA-256 `4a6e2ad6af6635472cbf4a4e5e25046b2453793bf2be8a9b9f29c3cb88adc0cf`; fitted 24 × 24 coverage mask (`--drop rect`); mask SHA-256 `27d0b396381a3460f312e9cdfe74f627a24308fb84032b93dde928f2f1ac2448` | No artwork-specific licence or trademark grant verified. Policy `silent`: no separate policy found |
| `oxide.svg` | Oxide CLI | [Pinned SVG](https://docs.oxide.computer/favicon.svg); retrieved 2026-12-08, source SHA-256 `0f5cb072f7aad763b1a0af972a05535bc051d2240a9f60c8b74a1d105ece7094`; fitted 24 × 24 coverage mask (`--keep-fill #080f11`); mask SHA-256 `c018e0235ebd104c36c4a010457a330ab1a2447c6971ff9760a665101b6773d8` | No separate artwork licence verified. Policy `silent`: no separate policy found |
| `vite-plus.svg` | Vite+ | [Pinned SVG](https://raw.githubusercontent.com/voidzero-dev/community-design-resources/6395a5db8e726625f36483d1cd64f6dcd210d3c5/brand-assets/vite%2B/vite%2B-icon-mono-light.svg); retrieved 2026-12-08, source SHA-256 `c06f139ab4e9f854e4d7e2bc6eeea86faa91b3d638a6e2dc42257cdc0b708880`; fitted 24 × 24 coverage mask after source-vector extraction (`vite-plus-geometry`); mask SHA-256 `770db643d7464e2101db2d2c194242e61971853f103d98e9866537560ff110a3` | CC BY-NC-SA 4.0 for the pinned VoidZero design asset. Policy `restricted`: [upstream record](https://raw.githubusercontent.com/voidzero-dev/community-design-resources/6395a5db8e726625f36483d1cd64f6dcd210d3c5/LICENSE) — “All assets in this repository are licensed under CC BY-NC-SA 4.0 and may not be used for commercial purposes, promotional activities, endorsement, or to imply partnership or affiliation without explicit permission.” |
| `omp.svg` | Oh My Pi | [Pinned SVG](https://omp.sh/favicon.svg); retrieved 2026-12-08, source SHA-256 `d66cd359fe20f0fe8768082dfa741ee85fadd1d28145b5d2cf9d2243625265e9`; fitted 24 × 24 coverage mask (`--keep-fill url(#g)`); mask SHA-256 `023115d3465188eea14514cfedcfc9d96161d8390651cf3372e67675ac0c4939` | No separate artwork licence verified. Policy `silent`: no separate policy found |
| `codebuddy.svg` | CodeBuddy Code | [Pinned SVG](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/codebuddy.svg), from [recorded first-party source](https://www.codebuddy.cn); retrieved 2026-12-08, source SHA-256 `453a364e21235a82255d13f313896d6b0b86ec26c1480004b4dd5a7fcc37bf8b`; fitted 24 × 24 coverage mask; mask SHA-256 `22022575bcbb88d7eaa8f4d7e34c77532179076277a61075b50c8e84dd6aed36` | CC0-1.0 (Simple Icons 16.40.0; package LICENSE.md) Policy `silent`: no separate policy found |
| `gcloud.svg` | Google Cloud CLI | [Pinned SVG](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/googlecloud.svg), from [recorded first-party source](https://cloud.google.com); retrieved 2026-12-08, source SHA-256 `534a0359c2784e152f5c88ce64a56976036d7336c7831775c995977fd3432713`; fitted 24 × 24 coverage mask; mask SHA-256 `637aad96b2b07dffcbf6aaa8a9730d9bc5427c608c21132e5e787a2075abc87b` | Simple Icons package CC0 1.0; icon-level licence not stated in local metadata. https://github.com/simple-icons/simple-icons/blob/16.40.0/LICENSE.md Policy `silent`: [upstream record](https://cloud.google.com) |
| `adb.svg` | Android Debug Bridge | [Pinned SVG](https://raw.githubusercontent.com/simple-icons/simple-icons/16.40.0/icons/android.svg), from [recorded first-party source](https://partnermarketinghub.withgoogle.com/brands/android/visual-identity/visual-identity/logo-lock-ups); retrieved 2026-12-08, source SHA-256 `ff571c5e21163f07dd7176d4670411344f55409d36eb6346b402210ad7c02c4b`; fitted 24 × 24 coverage mask; mask SHA-256 `6c6083ddc285dd21e3ef8761717ea9235cecfdb4ff5fb9716f62781942ba9ded` | CC-BY-3.0 per Simple Icons metadata; attribution is required; trademark rights are not included in the licence. Policy `permits`: [upstream record](https://developer.android.com/distribute/marketing-tools/brand-guidelines#android_robot) — “The green Android robot can be reproduced and/or modified as long as the following Creative Commons attribution line is included in the creative:” |
| `grok-build.svg` | Grok Build | [Pinned SVG](https://grok.com/images/favicon.svg); retrieved 2026-12-08, source SHA-256 `c3db0dfaf760b702b8490c6cbefe07fd8bfe00db43cae6a0acccf768f44d6179`; fitted 24 × 24 coverage mask after source-vector extraction (`grok-glyph`); mask SHA-256 `283e907c8cac264b18afaf184fbf4adc1c1c9a0c33ccb92e045c7a10bed8f290` | No separate artwork licence verified. Policy `silent`: no separate policy found |
| `devin.svg` | Devin CLI | [Pinned SVG](https://mintcdn.com/cognitionai/Hhrl_8XUBqA4VQ6v/logo/favicon.svg?fit=max&auto=format&n=Hhrl_8XUBqA4VQ6v&q=85&s=ab641f30c01bf5374b90b62209db569e); retrieved 2026-12-08, source SHA-256 `fe0753d2e3823bc1eb8a37943234fac63733b8c9e8abff0ca0402a6c7ddcd682`; fitted 24 × 24 coverage mask; mask SHA-256 `5a8caf57a26da74e739a6447465f3b8b334c2bae090676ffd1621207704a7f6d` | No separate artwork licence verified. Policy `silent`: no separate policy found |
| `ibm-bob.svg` | IBM Bob | [Pinned SVG](https://bob.ibm.com/icon.svg?v=1); retrieved 2026-12-08, source SHA-256 `2d0239059a21146a37f2b1c365ae83724b564e078b78e1f57990537712ca01a6`; fitted 24 × 24 coverage mask after source-vector extraction (`bob-geometry`); mask SHA-256 `59bf1ab5ef6808bb96d1d5b9b731978cea1be633cf9552c49d3d54f689929e91` | No separate artwork licence verified. Policy `silent`: no separate policy found |
| `tessl.svg` | Tessl | [Pinned SVG](https://tessl.io/favicon.svg); retrieved 2026-12-08, source SHA-256 `314bc6a726f2f570de0a4059722de7e7bf38d7079a490c8f8a8156a76b44fe7f`; fitted 24 × 24 coverage mask after source-vector extraction (`visible-paths`); mask SHA-256 `24b9fa0163e55a9ab5d3115ad13ee84f951fdf4fdc5026cce81b97085f0e8396` | No separate artwork licence verified. Policy `silent`: no separate policy found |
| `glab.svg` | GLab | [Pinned SVG](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/gitlab.svg), from [recorded first-party source](https://about.gitlab.com/press/press-kit/); retrieved 2026-12-08, source SHA-256 `c7c39058bd1b6f9f40334383bd5136bb8c5ba5e6a24200f2d1f18365e2526e28`; fitted 24 × 24 coverage mask; mask SHA-256 `7d72779f3237a417eb644588d4da2ebbd4cee6447f38a3ba2aaa2279bf921b79` | No icon-specific licence recorded in Simple Icons metadata; Simple Icons is CC0 but warns individual icons may not be. Policy `restricted`: [upstream record](https://handbook.gitlab.com/handbook/marketing/brand-experience/trademark-guidelines/) — “Use of the Logos is not permitted under these Guidelines, except for the limited purpose set out in Section 3.1. below.” |
| `gitlab-duo.svg` | GitLab Duo | [Pinned SVG](https://cdn.jsdelivr.net/npm/@gitlab/svgs@3.175.0/dist/sprite_icons/tanuki-ai.svg); retrieved 2026-12-08, source SHA-256 `e2f5a2bba28967a22841907bcc16e05b97080b87af1259617bdbf9ea6880e734`; fitted 24 × 24 coverage mask; mask SHA-256 `8d1e83a71305639aaeed8459c2aafc43cb6ed55fd7ae8f49fe9566835bade50a` | MIT License in the pinned @gitlab/svgs package; GitLab trademark guidelines are separate. Policy `restricted`: [upstream record](https://handbook.gitlab.com/handbook/marketing/brand-experience/trademark-guidelines/) — “Use of the Logos is not permitted under these Guidelines, except for the limited purpose set out in Section 3.1. below.” |
| `colour/lua.svg` | Lua | Official 128 × 128 logo PNG, copied unchanged from `lua-5.4.8/doc/logo.gif` in the [Lua 5.4.8 release tarball](https://www.lua.org/ftp/lua-5.4.8.tar.gz) | Lua.org logo terms; notice below |

[herdr]: https://github.com/herdrdev/herdr/blob/fc0f99a5c54e40e60270c4f91c20ebaef03bb924/assets/logo.svg
[si]: https://github.com/simple-icons/simple-icons/tree/801eaab5b70f4933137069397ebbd2ce5f9ad56e
[lobe]: https://github.com/lobehub/lobe-icons/tree/05260484d9f4de68f90cc87a634ae68fa4043efd
[si16]: https://registry.npmjs.org/simple-icons/-/simple-icons-16.40.0.tgz
[php-logo]: https://www.php.net/download-logos.php
[ruby-logo]: https://www.ruby-lang.org/en/about/logo/
[psf-faq]: https://www.python.org/psf/trademarks-faq/
[vim-logo]: https://github.com/vim/vim/blob/6eb883d43956061e43981126575fbad40a901e1b/runtime/vimlogo.svg

Simple Icons releases its collection under CC0-1.0, and its disclaimer says
that an icon without a recorded licence is not thereby CC0: the drawing may
still belong to the brand. The brand colours `crates/gui/src/marks.rs` uses
are the `hex` values Simple Icons records for Claude, Google Gemini and Qwen,
and Antigravity's blue is the one Lobe Icons' `antigravity-color.svg` uses. A
later mark's hue is the colour its source gives the logo; a black or white
drawing has none and takes the theme's text colour.

`rex-gui` uses Deno's light-background shape as a theme-tinted mask on both
light and dark backgrounds. The [Deno brand guide](https://deno.com/brand)
calls for different artwork on dark backgrounds.

The Python mask does not include a TM symbol. The
[PSF trademark policy](https://www.python.org/psf/trademarks/) addresses the
symbol separately from the FAQ's shape guidance.

The Lua SVG is a carrier with one embedded image. It keeps the original PNG
bytes, viewport and white background. rex-gui scales the complete image
uniformly. It uses the terminal glyph when the logo is unavailable or colour
is off for the pane.

## Notices

Lobe Icons (`antigravity.svg`, `codex.svg`, `amp.svg`):

```
MIT License

Copyright (c) 2023 LobeHub

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

Primer Octicons (`copilot.svg`): the same MIT terms, with the notice
`Copyright (c) 2026 GitHub Inc.`

Lua (`colour/lua.svg`): [Lua.org logo terms](https://www.lua.org/images/),
separate from Lua's MIT software licence.

Copyright © 1998 Lua.org. Graphic design by Alexandre Nakonechnyj.

> Permission is hereby granted, without written agreement and without license
> or royalty fees, to use, copy, and distribute this logo for any purpose,
> including commercial applications, subject to the following conditions:
>
> - The origin of this logo must not be misrepresented; you must not claim
>   that you drew the original logo.
> - The only modification you can make is to adapt the orbiting text to your
>   product name.
> - The logo can be used in any scale as long as the relative proportions of
>   its elements are maintained.

Lua.org recommends crediting the designer in print and linking to
[Lua.org](https://www.lua.org/) if you show the logo on a web page.

SHA-256:

- `lua-5.4.8.tar.gz`:
  `4f18ddae154e793e46eeab727c59ef1c0c0c2b744e7b94219710d76f530629ae`
- `lua-5.4.8/doc/logo.gif` (PNG payload):
  `de4ca280a5561940ace4b1a72dc5bc1d96ac154e59c7ae32d98ddcde010baeaa`
- `colour/lua.svg` (SVG carrier):
  `ee0458195f4beb771c9da896e32b177f9457bd036bf15fb9ef1954ef521034c4`

herdr (`herdr.svg`): Apache License 2.0. The upstream source at the pinned
revision has no `NOTICE` file.

```
                                 Apache License
                           Version 2.0, January 2004
                        http://www.apache.org/licenses/

   TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION

   1. Definitions.

      "License" shall mean the terms and conditions for use, reproduction,
      and distribution as defined by Sections 1 through 9 of this document.

      "Licensor" shall mean the copyright owner or entity authorized by
      the copyright owner that is granting the License.

      "Legal Entity" shall mean the union of the acting entity and all
      other entities that control, are controlled by, or are under common
      control with that entity. For the purposes of this definition,
      "control" means (i) the power, direct or indirect, to cause the
      direction or management of such entity, whether by contract or
      otherwise, or (ii) ownership of fifty percent (50%) or more of the
      outstanding shares, or (iii) beneficial ownership of such entity.

      "You" (or "Your") shall mean an individual or Legal Entity
      exercising permissions granted by this License.

      "Source" form shall mean the preferred form for making modifications,
      including but not limited to software source code, documentation
      source, and configuration files.

      "Object" form shall mean any form resulting from mechanical
      transformation or translation of a Source form, including but
      not limited to compiled object code, generated documentation,
      and conversions to other media types.

      "Work" shall mean the work of authorship, whether in Source or
      Object form, made available under the License, as indicated by a
      copyright notice that is included in or attached to the work
      (an example is provided in the Appendix below).

      "Derivative Works" shall mean any work, whether in Source or Object
      form, that is based on (or derived from) the Work and for which the
      editorial revisions, annotations, elaborations, or other modifications
      represent, as a whole, an original work of authorship. For the purposes
      of this License, Derivative Works shall not include works that remain
      separable from, or merely link (or bind by name) to the interfaces of,
      the Work and Derivative Works thereof.

      "Contribution" shall mean any work of authorship, including
      the original version of the Work and any modifications or additions
      to that Work or Derivative Works thereof, that is intentionally
      submitted to Licensor for inclusion in the Work by the copyright owner
      or by an individual or Legal Entity authorized to submit on behalf of
      the copyright owner. For the purposes of this definition, "submitted"
      means any form of electronic, verbal, or written communication sent
      to the Licensor or its representatives, including but not limited to
      communication on electronic mailing lists, source code control systems,
      and issue tracking systems that are managed by, or on behalf of, the
      Licensor for the purpose of discussing and improving the Work, but
      excluding communication that is conspicuously marked or otherwise
      designated in writing by the copyright owner as "Not a Contribution."

      "Contributor" shall mean Licensor and any individual or Legal Entity
      on behalf of whom a Contribution has been received by Licensor and
      subsequently incorporated within the Work.

   2. Grant of Copyright License. Subject to the terms and conditions of
      this License, each Contributor hereby grants to You a perpetual,
      worldwide, non-exclusive, no-charge, royalty-free, irrevocable
      copyright license to reproduce, prepare Derivative Works of,
      publicly display, publicly perform, sublicense, and distribute the
      Work and such Derivative Works in Source or Object form.

   3. Grant of Patent License. Subject to the terms and conditions of
      this License, each Contributor hereby grants to You a perpetual,
      worldwide, non-exclusive, no-charge, royalty-free, irrevocable
      (except as stated in this section) patent license to make, have made,
      use, offer to sell, sell, import, and otherwise transfer the Work,
      where such license applies only to those patent claims licensable
      by such Contributor that are necessarily infringed by their
      Contribution(s) alone or by combination of their Contribution(s)
      with the Work to which such Contribution(s) was submitted. If You
      institute patent litigation against any entity (including a
      cross-claim or counterclaim in a lawsuit) alleging that the Work
      or a Contribution incorporated within the Work constitutes direct
      or contributory patent infringement, then any patent licenses
      granted to You under this License for that Work shall terminate
      as of the date such litigation is filed.

   4. Redistribution. You may reproduce and distribute copies of the
      Work or Derivative Works thereof in any medium, with or without
      modifications, and in Source or Object form, provided that You
      meet the following conditions:

      (a) You must give any other recipients of the Work or
          Derivative Works a copy of this License; and

      (b) You must cause any modified files to carry prominent notices
          stating that You changed the files; and

      (c) You must retain, in the Source form of any Derivative Works
          that You distribute, all copyright, patent, trademark, and
          attribution notices from the Source form of the Work,
          excluding those notices that do not pertain to any part of
          the Derivative Works; and

      (d) If the Work includes a "NOTICE" text file as part of its
          distribution, then any Derivative Works that You distribute must
          include a readable copy of the attribution notices contained
          within such NOTICE file, excluding those notices that do not
          pertain to any part of the Derivative Works, in at least one
          of the following places: within a NOTICE text file distributed
          as part of the Derivative Works; within the Source form or
          documentation, if provided along with the Derivative Works; or,
          within a display generated by the Derivative Works, if and
          wherever such third-party notices normally appear. The contents
          of the NOTICE file are for informational purposes only and
          do not modify the License. You may add Your own attribution
          notices within Derivative Works that You distribute, alongside
          or as an addendum to the NOTICE text from the Work, provided
          that such additional attribution notices cannot be construed
          as modifying the License.

      You may add Your own copyright statement to Your modifications and
      may provide additional or different license terms and conditions
      for use, reproduction, or distribution of Your modifications, or
      for any such Derivative Works as a whole, provided Your use,
      reproduction, and distribution of the Work otherwise complies with
      the conditions stated in this License.

   5. Submission of Contributions. Unless You explicitly state otherwise,
      any Contribution intentionally submitted for inclusion in the Work
      by You to the Licensor shall be under the terms and conditions of
      this License, without any additional terms or conditions.
      Notwithstanding the above, nothing herein shall supersede or modify
      the terms of any separate license agreement you may have executed
      with Licensor regarding such Contributions.

   6. Trademarks. This License does not grant permission to use the trade
      names, trademarks, service marks, or product names of the Licensor,
      except as required for reasonable and customary use in describing the
      origin of the Work and reproducing the content of the NOTICE file.

   7. Disclaimer of Warranty. Unless required by applicable law or
      agreed to in writing, Licensor provides the Work (and each
      Contributor provides its Contributions) on an "AS IS" BASIS,
      WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or
      implied, including, without limitation, any warranties or conditions
      of TITLE, NON-INFRINGEMENT, MERCHANTABILITY, or FITNESS FOR A
      PARTICULAR PURPOSE. You are solely responsible for determining the
      appropriateness of using or redistributing the Work and assume any
      risks associated with Your exercise of permissions under this License.

   8. Limitation of Liability. In no event and under no legal theory,
      whether in tort (including negligence), contract, or otherwise,
      unless required by applicable law (such as deliberate and grossly
      negligent acts) or agreed to in writing, shall any Contributor be
      liable to You for damages, including any direct, indirect, special,
      incidental, or consequential damages of any character arising as a
      result of this License or out of the use or inability to use the
      Work (including but not limited to damages for loss of goodwill,
      work stoppage, computer failure or malfunction, or any and all
      other commercial damages or losses), even if such Contributor
      has been advised of the possibility of such damages.

   9. Accepting Warranty or Additional Liability. While redistributing
      the Work or Derivative Works thereof, You may choose to offer,
      and charge a fee for, acceptance of support, warranty, indemnity,
      or other liability obligations and/or rights consistent with this
      License. However, in accepting such obligations, You may act only
      on Your own behalf and on Your sole responsibility, not on behalf
      of any other Contributor, and only if You agree to indemnify,
      defend, and hold each Contributor harmless for any liability
      incurred by, or claims asserted against, such Contributor by reason
      of your accepting any such warranty or additional liability.

   END OF TERMS AND CONDITIONS

   APPENDIX: How to apply the Apache License to your work.

      To apply the Apache License to your work, attach the following
      boilerplate notice, with the fields enclosed by brackets "[]"
      replaced with your own identifying information. (Don't include
      the brackets!)  The text should be enclosed in the appropriate
      comment syntax for the file format. We also recommend that a
      file or class name and description of purpose be included on the
      same "printed page" as the copyright notice for easier
      identification within third-party archives.

   Copyright [yyyy] [name of copyright owner]

   Licensed under the Apache License, Version 2.0 (the "License");
   you may not use this file except in compliance with the License.
   You may obtain a copy of the License at

       http://www.apache.org/licenses/LICENSE-2.0

   Unless required by applicable law or agreed to in writing, software
   distributed under the License is distributed on an "AS IS" BASIS,
   WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
   See the License for the specific language governing permissions and
   limitations under the License.
```

`git.svg` (Git):

```
Git Logo by Jason Long is licensed under a Creative Commons Attribution 3.0 Unported License (https://creativecommons.org/licenses/by/3.0/). Adapted from the official one-color Git icon by fitting and using it as a coverage mask.
```

`mise.svg` (mise):

```
MIT License

Copyright (c) 2025 Jeff Dickey

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

`jq.svg` (jq):

```
jq icon from the jq project documentation, by the jq authors. Licensed under Creative Commons CC BY 3.0 (https://creativecommons.org/licenses/by/3.0/). Adapted by removing dark-mode CSS, fitting the paths and making the two neutral shades a single mask.
```

`ollama.svg` (Ollama):

```
MIT License

Copyright (c) Ollama

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

`tmux.svg` (tmux):

```
Copyright (c) 2015, Jason Long <jason@jasonlong.me>

Permission to use, copy, modify, and/or distribute this software for any
purpose with or without fee is hereby granted, provided that the above
copyright notice and this permission notice appear in all copies.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF
OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.
```

`nvim.svg` (Neovim):

```
Neovim logo, Neovim project, https://neovim.io/. Simple Icons records CC-BY-SA-3.0 (https://creativecommons.org/licenses/by-sa/3.0/). Changes: one-color mask, fitted and rounded. This SVG adaptation is offered under CC BY-SA 3.0.
```

`helm.svg` (Helm):

```
Helm is a registered trademark of The Linux Foundation.
```

`kubectl.svg` (Kubernetes):

```
Kubernetes is a registered trademark of The Linux Foundation.
```

`rustc.svg` (Rust):

```
Rust logo, Rust Foundation, https://github.com/rust-lang/rust-artwork/tree/7b54b6689dc310db2f301d7bcda847f016bd447c/logo. CC BY 4.0 (https://creativecommons.org/licenses/by/4.0/). Adapted as a fitted one-colour mask for identifying the Rust toolchain. This use does not imply affiliation or endorsement by the Rust Foundation.
```

`maven.svg` (Apache Maven): Apache License 2.0, whose text is in the herdr
section above. The Maven logo is a trademark of the Apache Software
Foundation, and this use implies no endorsement.

`llama-cpp.svg` (llama.cpp):

```
llama.cpp artwork from the llama-brand repository (https://github.com/ggml-org/llama-brand/tree/9e91eb167731ae69a3f2108b3b577b6baf32dede). CC BY-NC 4.0 (https://creativecommons.org/licenses/by-nc/4.0/); the separate BRAND-USAGE.md allows identifying or referring to the project in software, including commercial distribution and a monochrome adaptation. The mark is an adapted SVG mask; use implies no endorsement.
```

`btop.svg` (btop++):

```
btop++ icon from the btop repository. Changed: removed the background/contrast outline and flattened striped fills into a monochrome mask.

Apache License
                           Version 2.0, January 2004
                        http://www.apache.org/licenses/

   TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION

   1. Definitions.

      "License" shall mean the terms and conditions for use, reproduction,
      and distribution as defined by Sections 1 through 9 of this document.

      "Licensor" shall mean the copyright owner or entity authorized by
      the copyright owner that is granting the License.

      "Legal Entity" shall mean the union of the acting entity and all
      other entities that control, are controlled by, or are under common
      control with that entity. For the purposes of this definition,
      "control" means (i) the power, direct or indirect, to cause the
      direction or management of such entity, whether by contract or
      otherwise, or (ii) ownership of fifty percent (50%) or more of the
      outstanding shares, or (iii) beneficial ownership of such entity.

      "You" (or "Your") shall mean an individual or Legal Entity
      exercising permissions granted by this License.

      "Source" form shall mean the preferred form for making modifications,
      including but not limited to software source code, documentation
      source, and configuration files.

      "Object" form shall mean any form resulting from mechanical
      transformation or translation of a Source form, including but
      not limited to compiled object code, generated documentation,
      and conversions to other media types.

      "Work" shall mean the work of authorship, whether in Source or
      Object form, made available under the License, as indicated by a
      copyright notice that is included in or attached to the work
      (an example is provided in the Appendix below).

      "Derivative Works" shall mean any work, whether in Source or Object
      form, that is based on (or derived from) the Work and for which the
      editorial revisions, annotations, elaborations, or other modifications
      represent, as a whole, an original work of authorship. For the purposes
      of this License, Derivative Works shall not include works that remain
      separable from, or merely link (or bind by name) to the interfaces of,
      the Work and Derivative Works thereof.

      "Contribution" shall mean any work of authorship, including
      the original version of the Work and any modifications or additions
      to that Work or Derivative Works thereof, that is intentionally
      submitted to Licensor for inclusion in the Work by the copyright owner
      or by an individual or Legal Entity authorized to submit on behalf of
      the copyright owner. For the purposes of this definition, "submitted"
      means any form of electronic, verbal, or written communication sent
      to the Licensor or its representatives, including but not limited to
      communication on electronic mailing lists, source code control systems,
      and issue tracking systems that are managed by, or on behalf of, the
      Licensor for the purpose of discussing and improving the Work, but
      excluding communication that is conspicuously marked or otherwise
      designated in writing by the copyright owner as "Not a Contribution."

      "Contributor" shall mean Licensor and any individual or Legal Entity
      on behalf of whom a Contribution has been received by Licensor and
      subsequently incorporated within the Work.

   2. Grant of Copyright License. Subject to the terms and conditions of
      this License, each Contributor hereby grants to You a perpetual,
      worldwide, non-exclusive, no-charge, royalty-free, irrevocable
      copyright license to reproduce, prepare Derivative Works of,
      publicly display, publicly perform, sublicense, and distribute the
      Work and such Derivative Works in Source or Object form.

   3. Grant of Patent License. Subject to the terms and conditions of
      this License, each Contributor hereby grants to You a perpetual,
      worldwide, non-exclusive, no-charge, royalty-free, irrevocable
      (except as stated in this section) patent license to make, have made,
      use, offer to sell, sell, import, and otherwise transfer the Work,
      where such license applies only to those patent claims licensable
      by such Contributor that are necessarily infringed by their
      Contribution(s) alone or by combination of their Contribution(s)
      with the Work to which such Contribution(s) was submitted. If You
      institute patent litigation against any entity (including a
      cross-claim or counterclaim in a lawsuit) alleging that the Work
      or a Contribution incorporated within the Work constitutes direct
      or contributory patent infringement, then any patent licenses
      granted to You under this License for that Work shall terminate
      as of the date such litigation is filed.

   4. Redistribution. You may reproduce and distribute copies of the
      Work or Derivative Works thereof in any medium, with or without
      modifications, and in Source or Object form, provided that You
      meet the following conditions:

      (a) You must give any other recipients of the Work or
          Derivative Works a copy of this License; and

      (b) You must cause any modified files to carry prominent notices
          stating that You changed the files; and

      (c) You must retain, in the Source form of any Derivative Works
          that You distribute, all copyright, patent, trademark, and
          attribution notices from the Source form of the Work,
          excluding those notices that do not pertain to any part of
          the Derivative Works; and

      (d) If the Work includes a "NOTICE" text file as part of its
          distribution, then any Derivative Works that You distribute must
          include a readable copy of the attribution notices contained
          within such NOTICE file, excluding those notices that do not
          pertain to any part of the Derivative Works, in at least one
          of the following places: within a NOTICE text file distributed
          as part of the Derivative Works; within the Source form or
          documentation, if provided along with the Derivative Works; or,
          within a display generated by the Derivative Works, if and
          wherever such third-party notices normally appear. The contents
          of the NOTICE file are for informational purposes only and
          do not modify the License. You may add Your own attribution
          notices within Derivative Works that You distribute, alongside
          or as an addendum to the NOTICE text from the Work, provided
          that such additional attribution notices cannot be construed
          as modifying the License.

      You may add Your own copyright statement to Your modifications and
      may provide additional or different license terms and conditions
      for use, reproduction, or distribution of Your modifications, or
      for any such Derivative Works as a whole, provided Your use,
      reproduction, and distribution of the Work otherwise complies with
      the conditions stated in this License.

   5. Submission of Contributions. Unless You explicitly state otherwise,
      any Contribution intentionally submitted for inclusion in the Work
      by You to the Licensor shall be under the terms and conditions of
      this License, without any additional terms or conditions.
      Notwithstanding the above, nothing herein shall supersede or modify
      the terms of any separate license agreement you may have executed
      with Licensor regarding such Contributions.

   6. Trademarks. This License does not grant permission to use the trade
      names, trademarks, service marks, or product names of the Licensor,
      except as required for reasonable and customary use in describing the
      origin of the Work and reproducing the content of the NOTICE file.

   7. Disclaimer of Warranty. Unless required by applicable law or
      agreed to in writing, Licensor provides the Work (and each
      Contributor provides its Contributions) on an "AS IS" BASIS,
      WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or
      implied, including, without limitation, any warranties or conditions
      of TITLE, NON-INFRINGEMENT, MERCHANTABILITY, or FITNESS FOR A
      PARTICULAR PURPOSE. You are solely responsible for determining the
      appropriateness of using or redistributing the Work and assume any
      risks associated with Your exercise of permissions under this License.

   8. Limitation of Liability. In no event and under no legal theory,
      whether in tort (including negligence), contract, or otherwise,
      unless required by applicable law (such as deliberate and grossly
      negligent acts) or agreed to in writing, shall any Contributor be
      liable to You for damages, including any direct, indirect, special,
      incidental, or consequential damages of any character arising as a
      result of this License or out of the use or inability to use the
      Work (including but not limited to damages for loss of goodwill,
      work stoppage, computer failure or malfunction, or any and all
      other commercial damages or losses), even if such Contributor
      has been advised of the possibility of such damages.

   9. Accepting Warranty or Additional Liability. While redistributing
      the Work or Derivative Works thereof, You may choose to offer,
      and charge a fee for, acceptance of support, warranty, indemnity,
      or other liability obligations and/or rights consistent with this
      License. However, in accepting such obligations, You may act only
      on Your own behalf and on Your sole responsibility, not on behalf
      of any other Contributor, and only if You agree to indemnify,
      defend, and hold each Contributor harmless for any liability
      incurred by, or claims asserted against, such Contributor by reason
      of your accepting any such warranty or additional liability.

   END OF TERMS AND CONDITIONS

   APPENDIX: How to apply the Apache License to your work.

      To apply the Apache License to your work, attach the following
      boilerplate notice, with the fields enclosed by brackets "[]"
      replaced with your own identifying information. (Don't include
      the brackets!)  The text should be enclosed in the appropriate
      comment syntax for the file format. We also recommend that a
      file or class name and description of purpose be included on the
      same "printed page" as the copyright notice for easier
      identification within third-party archives.

   Copyright [yyyy] [name of copyright owner]

   Licensed under the Apache License, Version 2.0 (the "License");
   you may not use this file except in compliance with the License.
   You may obtain a copy of the License at

       http://www.apache.org/licenses/LICENSE-2.0

   Unless required by applicable law or agreed to in writing, software
   distributed under the License is distributed on an "AS IS" BASIS,
   WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
   See the License for the specific language governing permissions and
   limitations under the License.
```

`flux.svg` (Flux):

```
Flux is a trademark of The Linux Foundation. See https://www.linuxfoundation.org/legal/trademark-usage.
```

`argocd.svg` (Argo CD):

```
Argo is a trademark of The Linux Foundation.
```

`tilt.svg` (Tilt):

```
Tilt logo from the Tilt repository. Changed: removed the green ground and used its inner white turbine as a black path mask.

Apache License
                           Version 2.0, January 2004
                        http://www.apache.org/licenses/

   TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION

   1. Definitions.

      "License" shall mean the terms and conditions for use, reproduction,
      and distribution as defined by Sections 1 through 9 of this document.

      "Licensor" shall mean the copyright owner or entity authorized by
      the copyright owner that is granting the License.

      "Legal Entity" shall mean the union of the acting entity and all
      other entities that control, are controlled by, or are under common
      control with that entity. For the purposes of this definition,
      "control" means (i) the power, direct or indirect, to cause the
      direction or management of such entity, whether by contract or
      otherwise, or (ii) ownership of fifty percent (50%) or more of the
      outstanding shares, or (iii) beneficial ownership of such entity.

      "You" (or "Your") shall mean an individual or Legal Entity
      exercising permissions granted by this License.

      "Source" form shall mean the preferred form for making modifications,
      including but not limited to software source code, documentation
      source, and configuration files.

      "Object" form shall mean any form resulting from mechanical
      transformation or translation of a Source form, including but
      not limited to compiled object code, generated documentation,
      and conversions to other media types.

      "Work" shall mean the work of authorship, whether in Source or
      Object form, made available under the License, as indicated by a
      copyright notice that is included in or attached to the work
      (an example is provided in the Appendix below).

      "Derivative Works" shall mean any work, whether in Source or Object
      form, that is based on (or derived from) the Work and for which the
      editorial revisions, annotations, elaborations, or other modifications
      represent, as a whole, an original work of authorship. For the purposes
      of this License, Derivative Works shall not include works that remain
      separable from, or merely link (or bind by name) to the interfaces of,
      the Work and Derivative Works thereof.

      "Contribution" shall mean any work of authorship, including
      the original version of the Work and any modifications or additions
      to that Work or Derivative Works thereof, that is intentionally
      submitted to Licensor for inclusion in the Work by the copyright owner
      or by an individual or Legal Entity authorized to submit on behalf of
      the copyright owner. For the purposes of this definition, "submitted"
      means any form of electronic, verbal, or written communication sent
      to the Licensor or its representatives, including but not limited to
      communication on electronic mailing lists, source code control systems,
      and issue tracking systems that are managed by, or on behalf of, the
      Licensor for the purpose of discussing and improving the Work, but
      excluding communication that is conspicuously marked or otherwise
      designated in writing by the copyright owner as "Not a Contribution."

      "Contributor" shall mean Licensor and any individual or Legal Entity
      on behalf of whom a Contribution has been received by Licensor and
      subsequently incorporated within the Work.

   2. Grant of Copyright License. Subject to the terms and conditions of
      this License, each Contributor hereby grants to You a perpetual,
      worldwide, non-exclusive, no-charge, royalty-free, irrevocable
      copyright license to reproduce, prepare Derivative Works of,
      publicly display, publicly perform, sublicense, and distribute the
      Work and such Derivative Works in Source or Object form.

   3. Grant of Patent License. Subject to the terms and conditions of
      this License, each Contributor hereby grants to You a perpetual,
      worldwide, non-exclusive, no-charge, royalty-free, irrevocable
      (except as stated in this section) patent license to make, have made,
      use, offer to sell, sell, import, and otherwise transfer the Work,
      where such license applies only to those patent claims licensable
      by such Contributor that are necessarily infringed by their
      Contribution(s) alone or by combination of their Contribution(s)
      with the Work to which such Contribution(s) was submitted. If You
      institute patent litigation against any entity (including a
      cross-claim or counterclaim in a lawsuit) alleging that the Work
      or a Contribution incorporated within the Work constitutes direct
      or contributory patent infringement, then any patent licenses
      granted to You under this License for that Work shall terminate
      as of the date such litigation is filed.

   4. Redistribution. You may reproduce and distribute copies of the
      Work or Derivative Works thereof in any medium, with or without
      modifications, and in Source or Object form, provided that You
      meet the following conditions:

      (a) You must give any other recipients of the Work or
          Derivative Works a copy of this License; and

      (b) You must cause any modified files to carry prominent notices
          stating that You changed the files; and

      (c) You must retain, in the Source form of any Derivative Works
          that You distribute, all copyright, patent, trademark, and
          attribution notices from the Source form of the Work,
          excluding those notices that do not pertain to any part of
          the Derivative Works; and

      (d) If the Work includes a "NOTICE" text file as part of its
          distribution, then any Derivative Works that You distribute must
          include a readable copy of the attribution notices contained
          within such NOTICE file, excluding those notices that do not
          pertain to any part of the Derivative Works, in at least one
          of the following places: within a NOTICE text file distributed
          as part of the Derivative Works; within the Source form or
          documentation, if provided along with the Derivative Works; or,
          within a display generated by the Derivative Works, if and
          wherever such third-party notices normally appear. The contents
          of the NOTICE file are for informational purposes only and
          do not modify the License. You may add Your own attribution
          notices within Derivative Works that You distribute, alongside
          or as an addendum to the NOTICE text from the Work, provided
          that such additional attribution notices cannot be construed
          as modifying the License.

      You may add Your own copyright statement to Your modifications and
      may provide additional or different license terms and conditions
      for use, reproduction, or distribution of Your modifications, or
      for any such Derivative Works as a whole, provided Your use,
      reproduction, and distribution of the Work otherwise complies with
      the conditions stated in this License.

   5. Submission of Contributions. Unless You explicitly state otherwise,
      any Contribution intentionally submitted for inclusion in the Work
      by You to the Licensor shall be under the terms and conditions of
      this License, without any additional terms or conditions.
      Notwithstanding the above, nothing herein shall supersede or modify
      the terms of any separate license agreement you may have executed
      with Licensor regarding such Contributions.

   6. Trademarks. This License does not grant permission to use the trade
      names, trademarks, service marks, or product names of the Licensor,
      except as required for reasonable and customary use in describing the
      origin of the Work and reproducing the content of the NOTICE file.

   7. Disclaimer of Warranty. Unless required by applicable law or
      agreed to in writing, Licensor provides the Work (and each
      Contributor provides its Contributions) on an "AS IS" BASIS,
      WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or
      implied, including, without limitation, any warranties or conditions
      of TITLE, NON-INFRINGEMENT, MERCHANTABILITY, or FITNESS FOR A
      PARTICULAR PURPOSE. You are solely responsible for determining the
      appropriateness of using or redistributing the Work and assume any
      risks associated with Your exercise of permissions under this License.

   8. Limitation of Liability. In no event and under no legal theory,
      whether in tort (including negligence), contract, or otherwise,
      unless required by applicable law (such as deliberate and grossly
      negligent acts) or agreed to in writing, shall any Contributor be
      liable to You for damages, including any direct, indirect, special,
      incidental, or consequential damages of any character arising as a
      result of this License or out of the use or inability to use the
      Work (including but not limited to damages for loss of goodwill,
      work stoppage, computer failure or malfunction, or any and all
      other commercial damages or losses), even if such Contributor
      has been advised of the possibility of such damages.

   9. Accepting Warranty or Additional Liability. While redistributing
      the Work or Derivative Works thereof, You may choose to offer,
      and charge a fee for, acceptance of support, warranty, indemnity,
      or other liability obligations and/or rights consistent with this
      License. However, in accepting such obligations, You may act only
      on Your own behalf and on Your sole responsibility, not on behalf
      of any other Contributor, and only if You agree to indemnify,
      defend, and hold each Contributor harmless for any liability
      incurred by, or claims asserted against, such Contributor by reason
      of your accepting any such warranty or additional liability.

   END OF TERMS AND CONDITIONS

   APPENDIX: How to apply the Apache License to your work.

      To apply the Apache License to your work, attach the following
      boilerplate notice, with the fields enclosed by brackets "[]"
      replaced with your own identifying information. (Don't include
      the brackets!)  The text should be enclosed in the appropriate
      comment syntax for the file format. We also recommend that a
      file or class name and description of purpose be included on the
      same "printed page" as the copyright notice for easier
      identification within third-party archives.

   Copyright [yyyy] [name of copyright owner]

   Licensed under the Apache License, Version 2.0 (the "License");
   you may not use this file except in compliance with the License.
   You may obtain a copy of the License at

       http://www.apache.org/licenses/LICENSE-2.0

   Unless required by applicable law or agreed to in writing, software
   distributed under the License is distributed on an "AS IS" BASIS,
   WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
   See the License for the specific language governing permissions and
   limitations under the License.
```

`task.svg` (Task):

```
The MIT License (MIT)

Copyright (c) 2016 Andrey Nering

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

`jupyterlab.svg` (JupyterLab):

```
Copyright (c) 2014, Project Jupyter
All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

* Redistributions of source code must retain the above copyright notice, this
  list of conditions and the following disclaimer.

* Redistributions in binary form must reproduce the above copyright notice,
  this list of conditions and the following disclaimer in the documentation
  and/or other materials provided with the distribution.

* Neither the name of the {organization} nor the names of its
  contributors may be used to endorse or promote products derived from
  this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT HOLDER OR CONTRIBUTORS BE LIABLE
FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL
DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR
SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER
CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY,
OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

`zig.svg` (Zig):

```
Zig Project logo (https://github.com/ziglang/logo/tree/6446ba8e37a0651da720d8869e1ce9264fa0c0b9), CC BY-SA 4.0 (https://creativecommons.org/licenses/by-sa/4.0/). Changed: converted the standalone orange mark's polygons to paths, fitted, and filled them black. The SVG adaptation is offered under CC BY-SA 4.0.
```

`yarn.svg` (Yarn):

```
Yarn logo, Yarn project assets, https://github.com/yarnpkg/assets/tree/76d30ca2aebed5b73ea8131d972218fb860bd32d. CC BY 4.0 (https://creativecommons.org/licenses/by/4.0/). Derived through Simple Icons and adapted to a 24 px path mask.
```

`prometheus.svg` (Prometheus):

```
Prometheus is a trademark of The Linux Foundation.
```

### PHP (`php.svg`)

[PHP logo][php-logo] by Colin Viebrock. The Simple Icons rendition is fitted
as a one-colour mask. This adaptation uses [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/).

### Ruby (`ruby.svg`)

[Ruby logo][ruby-logo], Copyright © 2006, Yukihiro Matsumoto. The Simple Icons
rendition is fitted as a one-colour mask. This adaptation uses
[CC BY-SA 2.5](https://creativecommons.org/licenses/by-sa/2.5/).

### Deno (`deno.svg`)

The [Deno docs licence](https://github.com/denoland/docs/blob/4677938916e6542544bef82205d0b2c451c9c510/LICENSE)
covers the source of the light-background mask.

```
MIT License

Copyright (c) 2018-2024 the Deno authors

Permission is hereby granted, free of charge, to any person obtaining a copy of
this software and associated documentation files (the "Software"), to deal in
the Software without restriction, including without limitation the rights to
use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of
the Software, and to permit persons to whom the Software is furnished to do so,
subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS
FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR
COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER
IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN
CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
```

### Perl (`perl.svg`)

The [Perl Logo](https://github.com/metacpan/perl-assets/blob/d942561f594feab70c7a8905d70d675c4bdd4d31/README.md),
Copyright (c) 2024 Olaf Alders, under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/).
Zach Roszczewski drew the original camel, commissioned by Neil Bowers.
Sébastien Feugère made the blessed artwork. The mask drops the white backing
and fits the black geometry to 24 × 24.

### Yazi (`yazi.svg`)

The [Yazi licence](https://github.com/sxyazi/yazi/blob/d41cd5684e03eaa80e9201a114ad51f966bb56b7/LICENSE)
covers the source logo.

```
MIT License

Copyright (c) 2023 - sxyazi

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

### Zellij (`zellij.svg`)

The [Zellij licence](https://github.com/zellij-org/zellij/blob/30f0567d8ad889ec7b99f7411f8a8cc23b159d05/LICENSE.md)
covers the source logo.

```
MIT License

Copyright (c) 2020 Zellij contributors

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

### OpenClaw (`openclaw.svg`)

OpenClaw project; first-party asset.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/openclaw/openclaw/5fe39c7cfedca68684eb7992b457818ee0583630/ui/src/assets/brand/openclaw-horizontal-light-text.svg). No artwork-specific licence or trademark grant verified.

### Hermes Agent (`hermes.svg`)

Copyright (c) 2025 Nous Research. The mask is fitted from the official black portrait in the Hermes Agent repository.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/NousResearch/hermes-agent/81137b92d4f8937d779c47385bd115e80af31392/assets/nous-girl-black.svg). MIT License for software source code, followed by the Third-Party Credentials and Fork Notice. No separate artwork licence or trademark policy stated.
[Source terms](https://github.com/NousResearch/hermes-agent/blob/81137b92d4f8937d779c47385bd115e80af31392/LICENSE): “The MIT License above applies to the software source code and does not grant permission to reuse Nous Research's registered client credentials.”
The Hermes Agent source licence is reproduced below. The credentials notice concerns Hermes forks; this batch does not copy the source code or credentials and makes no separate artwork grant claim.

```
MIT License

Copyright (c) 2025 Nous Research

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

---

Third-Party Credentials and Fork Notice

Open-source forks and redistributions of Hermes Agent need their own Google
Cloud OAuth client and must not reuse Nous Research's Google Cloud OAuth Client
ID. A fork's or redistribution's own OAuth client will not get Connect with
Gemini access unless it is approved by Google. The MIT License above applies to
the software source code and does not grant permission to reuse Nous Research's
registered client credentials.
```

### Flutter (`flutter.svg`, `colour/flutter.svg`)

Flutter is a trademark of Google LLC.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/simple-icons/simple-icons/16.40.0/icons/flutter.svg). CC0-1.0 per Simple Icons package licence, subject to its explicit reservation of trademark rights.
Colour SVG unchanged: [pinned source](https://raw.githubusercontent.com/flutter/website/c843153522b2714a0d5bc7cddfbfad3a4e25879d/sites/docs/web/assets/images/branding/flutter/logo/default.svg).
[Source terms](https://flutter.dev/brand): “Do not alter or use the Flutter mark in a way that may be confusing or misleading, and never use Flutter branding as the most prominent element on your page.”
The restriction is recorded; this inclusion does not imply authorization or endorsement.

### Node.js (`node.svg`, `colour/node.svg`)

Node.js® is a registered trademark of the OpenJS Foundation. The colour file
is the unmodified official logo.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/simple-icons/simple-icons/16.40.0/icons/nodedotjs.svg). Simple Icons collection CC0-1.0; underlying icon licence not established. OpenJS trademark policy restricts alteration.
Colour SVG unchanged: [pinned source](https://raw.githubusercontent.com/nodejs/nodejs.org/bcdaee20ecb1c72af67fd82a0601df6284ad034f/apps/site/public/static/logos/nodejsHex.svg).
[Source terms](https://trademark-policy.openjsf.org/): “A trademark must not be altered or amended in any way.”
The restriction is recorded; this inclusion does not imply authorization or endorsement.

### Playwright (`playwright.svg`, `colour/playwright.svg`)

Microsoft Playwright.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/microsoft/playwright/a859fdd96a2cecded7311f00f6fa09b40b1c49b9/packages/trace-viewer/public/playwright-logo.svg). No artwork-specific licence recorded.
Colour SVG unchanged: [pinned source](https://raw.githubusercontent.com/microsoft/playwright/a859fdd96a2cecded7311f00f6fa09b40b1c49b9/packages/trace-viewer/public/playwright-logo.svg).
[Source terms](https://www.microsoft.com/en-us/legal/intellectualproperty/trademarks): “Many uses, including our logos, app and product icons, and other designs, will require a license first.”
The restriction is recorded; this inclusion does not imply authorization or endorsement.

### Bun (`bun.svg`, `colour/bun.svg`)

Bun project; unmodified official logo.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/simple-icons/simple-icons/16.40.0/icons/bun.svg). Simple Icons collection CC0-1.0; underlying icon licence not established. The Bun press kit restricts recolouring.
Colour SVG unchanged: [pinned source](https://raw.githubusercontent.com/oven-sh/bun/ff812d42052bc5fece7521cff1965320f5f638a5/docs/logo/logo.svg).
[Source terms](https://bun.com/press-kit): “Please don't stretch, recolour or put a hat on the bun without asking.”
The restriction is recorded; this inclusion does not imply authorization or endorsement.

### Storybook (`storybook.svg`, `colour/storybook.svg`)

Copyright (c) 2017 Storybooks. MIT License.

Mask adapted from the [pinned source](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/storybook.svg). MIT License
Colour SVG unchanged: [pinned source](https://raw.githubusercontent.com/storybookjs/brand/92d14f36956244f79d5d9833386367e0e1e9bde5/icon/icon-storybook-default.svg).
[Source terms](https://raw.githubusercontent.com/storybookjs/brand/92d14f36956244f79d5d9833386367e0e1e9bde5/LICENSE): “Permission is hereby granted , free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the followingconditions:”

```
MIT License

Copyright (c) 2017 Storybooks

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

### Vite (`vite.svg`, `colour/vite.svg`)

VoidZero community design resources.

Mask adapted from the [pinned source](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/vite.svg). CC0 1.0 Universal; https://creativecommons.org/publicdomain/zero/1.0/
Colour SVG unchanged: [pinned source](https://raw.githubusercontent.com/voidzero-dev/community-design-resources/6395a5db8e726625f36483d1cd64f6dcd210d3c5/brand-assets/vite/vite-icon-color-bracketless.svg).
[Source terms](https://raw.githubusercontent.com/voidzero-dev/community-design-resources/6395a5db8e726625f36483d1cd64f6dcd210d3c5/LICENSE): “All assets in this repository are licensed under CC BY-NC-SA 4.0 and may not be used for commercial purposes, promotional activities, endorsement, or to imply partnership or affiliation without explicit permission.”
The restriction is recorded; this inclusion does not imply authorization or endorsement.
Design artwork is under [CC BY-NC-SA 4.0](https://creativecommons.org/licenses/by-nc-sa/4.0/); no additional commercial distribution permission was verified. The mask adaptation is under the same terms.

### Redis (`redis.svg`)

Simple Icons mark; CC0 1.0.

Mask adapted from the [pinned source](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/redis.svg). CC0 1.0 Universal; https://creativecommons.org/publicdomain/zero/1.0/

### Docker (`docker.svg`)

Docker project or trademark owner; no separate creator credit verified.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/simple-icons/simple-icons/16.40.0/icons/docker.svg). CC0-1.0 per Simple Icons package licence, subject to its explicit reservation of trademark rights.
[Source terms](https://www.docker.com/company/newsroom/media-resources/): “Don’t alter the mark or place it on backgrounds that compromise its clarity and legibility.”
The restriction is recorded; this inclusion does not imply authorization or endorsement.

### Cline (`cline.svg`)

Simple Icons 16.40.0; upstream source: https://cline.bot/assets/branding/logos/cline-wordmark-black.svg

Mask adapted from the [pinned source](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/cline.svg). CC0-1.0 (Simple Icons 16.40.0; package LICENSE.md)

### Ansible (`ansible.svg`)

Simple Icons mask. The Simple Icons package is CC0, and its disclaimer says an icon without a recorded licence is not thereby CC0.

Mask adapted from the [pinned source](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/ansible.svg). Simple Icons package CC0 1.0; icon-level licence not stated in local metadata. https://github.com/simple-icons/simple-icons/blob/16.40.0/LICENSE.md

### Daytona (`daytona.svg`)

Daytona. The monochrome site favicon uses light/dark CSS; its eight vector paths form the mask.

Mask adapted from the [pinned source](https://www.daytona.io/favicon.svg). No separate artwork licence verified.

### Swift (`swift.svg`, `colour/swift.svg`)

Swift project / Swift.org.

Mask adapted from the [pinned source](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/swift.svg). CC0 1.0 Universal; https://creativecommons.org/publicdomain/zero/1.0/
Colour SVG unchanged: [pinned source](https://raw.githubusercontent.com/swiftlang/swift-org-website/18f1b990f3e1d6f4631f4734ff629764b3a470d5/assets/images/icon-swift-color.svg).

### webpack (`webpack.svg`, `colour/webpack.svg`)

Webpack® is a registered trademark of the OpenJS Foundation. The colour file
is the webpack logo from the project's media repository.

Mask adapted from the [pinned source](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/webpack.svg). Custom; see webpack/media LICENSE and OpenJS policy.
Colour SVG unchanged: [pinned source](https://raw.githubusercontent.com/webpack/media/3fff8f411dd08b821ca85b71ce72d5929348d56e/logo/icon-square-small.svg).
[Source terms](https://raw.githubusercontent.com/webpack/media/3fff8f411dd08b821ca85b71ce72d5929348d56e/LICENSE): “Use of the webpack name and logo are subject to the terms of the JS Foundation Trademark Policy which is available at https://trademark-policy.openjsf.org/”
The restriction is recorded; this inclusion does not imply authorization or endorsement.

### Nuxt (`nuxt.svg`, `colour/nuxt.svg`)

Nuxt project; no separate creator credit verified.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/nuxt/nuxt.com/b018927cf8017cb953cbf30fef0ab64d9aab5213/public/assets/design-kit/icon-black.svg). No artwork-specific licence recorded.
Colour SVG unchanged: [pinned source](https://raw.githubusercontent.com/nuxt/nuxt.com/b018927cf8017cb953cbf30fef0ab64d9aab5213/public/assets/design-kit/icon-green.svg).

### Typst (`typst.svg`)

Simple Icons mark; CC0 1.0.

Mask adapted from the [pinned source](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/typst.svg). CC0 1.0 Universal; https://creativecommons.org/publicdomain/zero/1.0/

### goose (`goose.svg`)

Block, Inc. / goose project. The mask uses the official goose glyph with the white backing removed.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/block/goose/f49f860f4be727bec73925dd2609510da8bdeae0/ui/desktop/src/images/icon.svg). Apache License, Version 2.0 (repository); no separate artwork-specific terms verified.
[Source terms](https://github.com/block/goose/blob/f49f860f4be727bec73925dd2609510da8bdeae0/LICENSE): “Apache License Version 2.0, January 2004”

### Gatsby CLI (`gatsby.svg`)

Gatsby. The brand guide credits Sacha Greif for the original and Dustin Schau for the current logo.

Mask adapted from the [pinned source](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/gatsby.svg). Simple Icons collection CC0-1.0; underlying artwork licence not established.
[Source terms](https://www.gatsbyjs.com/guidelines/logo): “Do not change the typeface, or recreate, or manipulate the wordmark and/or the icon”
The restriction is recorded; this inclusion does not imply authorization or endorsement.

### Expo (`expo.svg`)

Expo project or trademark owner; no separate creator credit verified.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/simple-icons/simple-icons/16.40.0/icons/expo.svg). CC0-1.0 per Simple Icons package licence, subject to its explicit reservation of trademark rights.

### etcdctl (`etcdctl.svg`, `colour/etcdctl.svg`)

etcd is a trademark of The Linux Foundation.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/cncf/artwork/99e5ecd550bc065e5af27e55e9e64652ad6f6111/projects/etcd/icon/black/etcd-icon-black.svg). No separate copyright grant verified; Linux Foundation trademark policy.
Colour SVG unchanged: [pinned source](https://raw.githubusercontent.com/cncf/artwork/99e5ecd550bc065e5af27e55e9e64652ad6f6111/projects/etcd/icon/color/etcd-icon-color.svg).
[Source terms](https://www.linuxfoundation.org/legal/trademark-usage): “A trademark should not be altered or amended in any way.”
The restriction is recorded; this inclusion does not imply authorization or endorsement.
The trademark notice for this mark is in the Linux Foundation list at the top of this file, which is its first reference here. The policy asks for a notice at a mark's first or most prominent use, and the SVG carries no attribution edits.

### ClickHouse client (`clickhouse.svg`)

Simple Icons mask. The Simple Icons package is CC0, and its disclaimer says an icon without a recorded licence is not thereby CC0.

Mask adapted from the [pinned source](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/clickhouse.svg). Simple Icons package CC0 1.0; icon-level licence not stated in local metadata. https://github.com/simple-icons/simple-icons/blob/16.40.0/LICENSE.md

### Cypress (`cypress.svg`)

Cypress.io.

Mask adapted from the [pinned source](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/cypress.svg). Simple Icons collection CC0-1.0; underlying artwork licence not established.
[Source terms](https://www.cypress.io/terms-of-use): “Cypress trademarks may only be used publicly with permission from Cypress.”
The restriction is recorded; this inclusion does not imply authorization or endorsement.

### Homebrew (`brew.svg`)

Homebrew project or trademark owner; no separate creator credit verified.

Mask adapted from the [pinned source](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/homebrew.svg). No icon-specific licence recorded in Simple Icons metadata; Simple Icons is CC0 but warns individual icons may not be.

### Terraform (`terraform.svg`)

Simple Icons mark; CC0 1.0.

Mask adapted from the [pinned source](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/terraform.svg). CC0 1.0 Universal; https://creativecommons.org/publicdomain/zero/1.0/

### Julia (`julia.svg`, `colour/julia.svg`)

Copyright © 2012–2022 Stefan Karpinski, Julia Logo Graphics. The three-dot original remains unchanged; the fitted mask is an adaptation under CC BY-NC-SA 4.0.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/JuliaLang/julia-logo-graphics/13d22895e5cc62d12750760f853efa5f29e33baa/images/julia-dots.svg). Creative Commons “BY-NC-SA” 4.0 License.
Colour SVG unchanged: [pinned source](https://raw.githubusercontent.com/JuliaLang/julia-logo-graphics/13d22895e5cc62d12750760f853efa5f29e33baa/images/julia-dots.svg).
[Source terms](https://raw.githubusercontent.com/JuliaLang/julia-logo-graphics/13d22895e5cc62d12750760f853efa5f29e33baa/LICENSE.md): “You may not use the material for commercial purposes.”
The restriction is recorded; this inclusion does not imply authorization or endorsement.
Design artwork is under [CC BY-NC-SA 4.0](https://creativecommons.org/licenses/by-nc-sa/4.0/); no additional commercial distribution permission was verified. The mask adaptation is under the same terms.

```
Logo designs in this repository are

- **Copyright (c) 2012-2022:** Stefan Karpinski \<stefan@karpinski.org\>.

These designs are licensed under the Creative Commons
["BY-NC-SA" 4.0](https://creativecommons.org/licenses/by-nc-sa/4.0/) License.
This means that you are free to:

- **Share** — copy and redistribute the material in any medium or format
- **Adapt** — remix, transform, and build upon the material

The licensor cannot revoke these freedoms as long as you follow the license terms:

- **Attribution** — You must give appropriate credit, provide a link to the license,
  and indicate if changes were made. You may do so in any reasonable manner, but not
  in any way that suggests the licensor endorses you or your use.
- **NonCommercial** — You may not use the material for commercial purposes.
- **ShareAlike** — If you remix, transform, or build upon the material, you must
  distribute your contributions under the same license as the original.
- **No additional restrictions** — You may not apply legal terms or technological
  measures that legally restrict others from doing anything the license permits.

If you wish to use the Julia logo as is or derive another logo from it for commercial
purposes, you must contact the licensor, [Stefan Karpinski](stefan@karpinski.org), for
permission to do so as such usage is not covered under this license.

---

Source code in this repository is licensed under the MIT "Expat" License:

> Copyright (c) 2017-2022: Contributors.
>
> Permission is hereby granted, free of charge, to any person obtaining a copy
> of this software and associated documentation files (the "Software"), to deal
> in the Software without restriction, including without limitation the rights
> to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
> copies of the Software, and to permit persons to whom the Software is
> furnished to do so, subject to the following conditions:
>
> The above copyright notice and this permission notice shall be included in all
> copies or substantial portions of the Software.
>
> THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
> IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
> FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
> AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
> LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
> OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
> SOFTWARE.
```

### Apache Airflow (`airflow.svg`, `colour/airflow.svg`)

Apache Airflow is a trademark of The Apache Software Foundation. No endorsement implied.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/apache/airflow/9fe8f5c5b355bdde8b0259a4ffd6f62d0725efa0/registry/public/favicon.svg). Apache License, Version 2.0; the project NOTICE follows.
Colour SVG unchanged: [pinned source](https://raw.githubusercontent.com/apache/airflow/9fe8f5c5b355bdde8b0259a4ffd6f62d0725efa0/registry/public/favicon.svg).
[Source terms](https://www.apache.org/foundation/marks/): “The VP, Brand Management, a member of the Brand Management Committee, or the relevant Apache project's VP must approve in writing all other uses of Apache Foo (and similar) graphic logos.”
The restriction is recorded; this inclusion does not imply authorization or endorsement.
The full Apache-2.0 text appears once, under Notices. The copyright licence and
the trademark rules are separate.

```
Apache Airflow
Copyright 2016-2026 The Apache Software Foundation

This product includes software developed at
The Apache Software Foundation (http://www.apache.org/).
```

### GitHub CLI (`gh.svg`)

GitHub CLI project or trademark owner; no separate creator credit verified.

Mask adapted from the [pinned source](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/github.svg). No icon-specific licence recorded in Simple Icons metadata; Simple Icons is CC0 but warns individual icons may not be.
[Source terms](https://brand.github.com/foundations/logo#usage): “Do not use GitHub trademarks, logos, or artwork without GitHub’s prior written permission.”
The restriction is recorded; this inclusion does not imply authorization or endorsement.

### Jest (`jest.svg`)

Jest project; no separate creator credit verified.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/jestjs/jest/aa88f7cf0bfc7a3a2efbfcab97914886b22d4454/website/static/img/favicon/safari-pinned-tab.svg). No artwork-specific licence recorded.

### Apache Spark (`spark.svg`)

Apache Spark is a trademark of The Apache Software Foundation. No endorsement implied.

Mask adapted from the [pinned source](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/apachespark.svg). Simple Icons collection, CC0-1.0; no licence recorded for the icon itself.
[Source terms](https://www.apache.org/foundation/marks/): “The VP, Brand Management, a member of the Brand Management Committee, or the relevant Apache project's VP must approve in writing all other uses of Apache Foo (and similar) graphic logos.”
The restriction is recorded; this inclusion does not imply authorization or endorsement.
The mask is drawn from Simple Icons, so no Apache-2.0 text covers it. The
trademark rules are separate from copyright.

### Babel (`babel.svg`)

Babel project; no separate creator credit verified.

Mask adapted from the [pinned source](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/babel.svg). Simple Icons collection CC0-1.0; underlying artwork licence not established.

### DuckDB (`duckdb.svg`)

DuckDB Foundation and DuckDB project.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/simple-icons/simple-icons/16.40.0/icons/duckdb.svg). CC0-1.0 per Simple Icons package licence, subject to its explicit reservation of trademark rights.

### esbuild (`esbuild.svg`, `colour/esbuild.svg`)

Copyright (c) 2020 Evan Wallace, from repository MIT licence.

Mask adapted from the [pinned source](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/esbuild.svg). Simple Icons collection CC0-1.0; underlying artwork licence not established.
Colour SVG unchanged: [pinned source](https://raw.githubusercontent.com/evanw/esbuild/ac542f913908d7326b65eb2e01f0559ed135a40e/images/logo.svg).

### Vault (`vault.svg`)

Simple Icons mark; CC0 1.0.

Mask adapted from the [pinned source](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/vault.svg). CC0 1.0 Universal; https://creativecommons.org/publicdomain/zero/1.0/

### Cua (`cua.svg`)

TryCua. Official standalone black mark from the Cua site’s brand assets.

Mask adapted from the [pinned source](https://www.cua.ai/_spaces/brand/cua_logo_black_new.svg). No separate artwork licence verified.

### K3s (`k3s.svg`, `colour/k3s.svg`)

K3s is a trademark of The Linux Foundation.

Mask adapted from the [pinned source](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/k3s.svg). No artwork-specific licence recorded.
Colour SVG unchanged: [pinned source](https://raw.githubusercontent.com/cncf/artwork/99e5ecd550bc065e5af27e55e9e64652ad6f6111/projects/k3s/icon/color/k3s-icon-color.svg).
[Source terms](https://www.linuxfoundation.org/legal/trademark-usage): “A trademark should not be altered or amended in any way.”
The restriction is recorded; this inclusion does not imply authorization or endorsement.
The trademark notice for this mark is in the Linux Foundation list at the top of this file, which is its first reference here. The policy asks for a notice at a mark's first or most prominent use, and the SVG carries no attribution edits.

### Apache Kafka (`kafka.svg`)

Apache Kafka is a trademark of The Apache Software Foundation. No endorsement implied.

Mask adapted from the [pinned source](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/apachekafka.svg). Simple Icons collection, CC0-1.0; no licence recorded for the icon itself.
[Source terms](https://www.apache.org/foundation/marks/): “The VP, Brand Management, a member of the Brand Management Committee, or the relevant Apache project's VP must approve in writing all other uses of Apache Foo (and similar) graphic logos.”
The restriction is recorded; this inclusion does not imply authorization or endorsement.
The mask is drawn from Simple Icons, so no Apache-2.0 text covers it. The
trademark rules are separate from copyright.

### SWC (`swc.svg`)

SWC project; no separate creator credit verified.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/swc-project/logo/3541c5953a9f497d7a69af80200c403918291e2b/svg/swc_black.svg). No artwork-specific licence recorded.

### Podman (`podman.svg`, `colour/podman.svg`)

Podman is a trademark of The Linux Foundation.

Mask adapted from the [pinned source](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/podman.svg). CC0 1.0 Universal; https://creativecommons.org/publicdomain/zero/1.0/
Colour SVG unchanged: [pinned source](https://raw.githubusercontent.com/cncf/artwork/99e5ecd550bc065e5af27e55e9e64652ad6f6111/projects/podman-container-tools/icon/color/podman-icon-color.svg).
[Source terms](https://www.linuxfoundation.org/legal/trademark-usage): “A trademark should not be altered or amended in any way.”
The restriction is recorded; this inclusion does not imply authorization or endorsement.
The trademark notice for this mark is in the Linux Foundation list at the top of this file, which is its first reference here. The policy asks for a notice at a mark's first or most prominent use, and the SVG carries no attribution edits.

### Jujutsu (`jj.svg`, `colour/jj.svg`)

Jujutsu project. Original two-bird docs tile (including its upstream background) and separate silhouettes fitted as a mask.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/jj-vcs/jj/24d853fea0f51bf045ab760173aa65aeb9695ba2/web/docs/public/images/jj-logo.svg). Apache License, Version 2.0 (project repository); no standalone logo clause verified.
Colour SVG unchanged: [pinned source](https://raw.githubusercontent.com/jj-vcs/jj/24d853fea0f51bf045ab760173aa65aeb9695ba2/web/docs/public/images/jj-logo.svg).

### Grafana k6 (`k6.svg`, `colour/k6.svg`)

Grafana k6 project, assets/logo.svg

Mask adapted from the [pinned source](https://raw.githubusercontent.com/grafana/k6/9ef3a72591c74af04a930f83e3b12cfa0f09841d/assets/logo.svg). No artwork-specific licence verified.
Colour SVG unchanged: [pinned source](https://raw.githubusercontent.com/grafana/k6/9ef3a72591c74af04a930f83e3b12cfa0f09841d/assets/logo.svg).

### Turborepo (`turborepo.svg`)

Simple Icons mark; CC0 1.0.

Mask adapted from the [pinned source](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/turborepo.svg). CC0 1.0 Universal; https://creativecommons.org/publicdomain/zero/1.0/

### Micro (`micro.svg`)

Micro project or trademark owner; no separate creator credit verified.

Mask adapted from the [pinned source](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/microeditor.svg). No icon-specific licence recorded in Simple Icons metadata; Simple Icons is CC0 but warns individual icons may not be.

### Consul (`consul.svg`)

HashiCorp Consul, product favicon in its public Consul UI repository.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/hashicorp/consul/f0d9b47d7afd4352f4a891ced1c6625fabac3f18/ui/packages/consul-ui/public/assets/favicon.svg). No separate artwork licence verified.

### Mastra (`mastra.svg`)

Mastra, first-party icon from its project site. The mask is the white molecular mark, not the black tile.

Mask adapted from the [pinned source](https://mastra.ai/favicon/new-brand/icon.svg). No separate artwork licence verified.

### Crush (`crush.svg`, `colour/crush.svg`)

Copyright 2025-2026 Charmbracelet, Inc. The original heartbit drawing comes from the Crush repository.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/charmbracelet/crush/c534c311316d4001d59191fdb32da04ceadde1e8/internal/cmd/stats/heartbit.svg). Functional Source License, Version 1.1, MIT Future License (FSL-1.1-MIT) at the source pin; no separate mark grant stated.
Colour SVG unchanged: [pinned source](https://raw.githubusercontent.com/charmbracelet/crush/c534c311316d4001d59191fdb32da04ceadde1e8/internal/cmd/stats/heartbit.svg).
[Source terms](https://github.com/charmbracelet/crush/blob/c534c311316d4001d59191fdb32da04ceadde1e8/LICENSE.md): “Except for displaying the License Details and identifying us as the origin of the Software, you have no right under these Terms and Conditions to use our trademarks, trade names, service marks or product names.”
The restriction is recorded; this inclusion does not imply authorization or endorsement.

```
# Functional Source License, Version 1.1, MIT Future License

## Abbreviation

FSL-1.1-MIT

## Notice

Copyright 2025-2026 Charmbracelet, Inc.

## Terms and Conditions

### Licensor ("We")

The party offering the Software under these Terms and Conditions.

### The Software

The "Software" is each version of the software that we make available under
these Terms and Conditions, as indicated by our inclusion of these Terms and
Conditions with the Software.

### License Grant

Subject to your compliance with this License Grant and the Patents,
Redistribution and Trademark clauses below, we hereby grant you the right to
use, copy, modify, create derivative works, publicly perform, publicly display
and redistribute the Software for any Permitted Purpose identified below.

### Permitted Purpose

A Permitted Purpose is any purpose other than a Competing Use. A Competing Use
means making the Software available to others in a commercial product or
service that:

1. substitutes for the Software;

2. substitutes for any other product or service we offer using the Software
   that exists as of the date we make the Software available; or

3. offers the same or substantially similar functionality as the Software.

Permitted Purposes specifically include using the Software:

1. for your internal use and access;

2. for non-commercial education;

3. for non-commercial research; and

4. in connection with professional services that you provide to a licensee
   using the Software in accordance with these Terms and Conditions.

### Patents

To the extent your use for a Permitted Purpose would necessarily infringe our
patents, the license grant above includes a license under our patents. If you
make a claim against any party that the Software infringes or contributes to
the infringement of any patent, then your patent license to the Software ends
immediately.

### Redistribution

The Terms and Conditions apply to all copies, modifications and derivatives of
the Software.

If you redistribute any copies, modifications or derivatives of the Software,
you must include a copy of or a link to these Terms and Conditions and not
remove any copyright notices provided in or with the Software.

### Disclaimer

THE SOFTWARE IS PROVIDED "AS IS" AND WITHOUT WARRANTIES OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING WITHOUT LIMITATION WARRANTIES OF FITNESS FOR A PARTICULAR
PURPOSE, MERCHANTABILITY, TITLE OR NON-INFRINGEMENT.

IN NO EVENT WILL WE HAVE ANY LIABILITY TO YOU ARISING OUT OF OR RELATED TO THE
SOFTWARE, INCLUDING INDIRECT, SPECIAL, INCIDENTAL OR CONSEQUENTIAL DAMAGES,
EVEN IF WE HAVE BEEN INFORMED OF THEIR POSSIBILITY IN ADVANCE.

### Trademarks

Except for displaying the License Details and identifying us as the origin of
the Software, you have no right under these Terms and Conditions to use our
trademarks, trade names, service marks or product names.

## Grant of Future License

We hereby irrevocably grant you an additional license to use the Software under
the MIT license that is effective on the second anniversary of the date we make
the Software available. On or after that date, you may use the Software under
the MIT license, in which case the following will apply:

Permission is hereby granted, free of charge, to any person obtaining a copy of
this software and associated documentation files (the "Software"), to deal in
the Software without restriction, including without limitation the rights to
use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies
of the Software, and to permit persons to whom the Software is furnished to do
so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

---

MIT License

Copyright (c) 2025-03-21 - 2025-05-30 Kujtim Hoxha

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

### Kilo (`kilo.svg`, `colour/kilo.svg`)

kilo first-party artwork from its upstream repository.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/Kilo-Org/kilocode/e7196efd2bf5603f177ad3883f48a9f796db0a10/packages/kilo-docs/public/favicon/favicon.svg). No artwork-specific licence recorded.
Colour SVG unchanged: [pinned source](https://raw.githubusercontent.com/Kilo-Org/kilocode/e7196efd2bf5603f177ad3883f48a9f796db0a10/packages/kilo-docs/public/favicon/favicon.svg).

### ESLint (`eslint.svg`, `colour/eslint.svg`)

ESLint® is a registered trademark of the OpenJS Foundation. No endorsement is
implied.

Mask adapted from the [pinned source](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/eslint.svg). Simple Icons collection CC0-1.0; underlying artwork licence not established.
Colour SVG unchanged: [pinned source](https://raw.githubusercontent.com/openjs-foundation/artwork/3816245ebbf4707bdafde748350ac8476b6b5b62/projects/eslint/eslint-icon-color.svg).
[Source terms](https://trademark-policy.openjsf.org/): “A trademark must not be altered or amended in any way.”
The restriction is recorded; this inclusion does not imply authorization or endorsement.

### Vagrant (`vagrant.svg`)

Simple Icons mark; CC0 1.0.

Mask adapted from the [pinned source](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/vagrant.svg). CC0 1.0 Universal; https://creativecommons.org/publicdomain/zero/1.0/

### Biome (`biome.svg`, `colour/biome.svg`)

Alexandru-Ștefan Gârleanu, Biome Core Contributors and Maintainers. CC BY-SA 4.0; the mask adaptation uses the same licence.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/biomejs/resources/8829f6bb708d202ea6e796a0077503a0a35552ff/svg/icon-light-mono-transparent.svg). CC BY-SA 4.0
Colour SVG unchanged: [pinned source](https://raw.githubusercontent.com/biomejs/resources/8829f6bb708d202ea6e796a0077503a0a35552ff/svg/icon-light-transparent.svg).
[Source terms](https://raw.githubusercontent.com/biomejs/resources/8829f6bb708d202ea6e796a0077503a0a35552ff/LICENSE.md): “Biome by Alexandru-Ștefan Gârleanu, Biome Core Contributors and Maintainers is licensed under Attribution-ShareAlike 4.0 International”
The mask adaptation is offered under [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/), with the original source and creator credit in both copies.

### D2 (`d2.svg`, `colour/d2.svg`)

Terrastruct D2 project. The official homepage identifies this SVG as its D2 logo. The monochrome construction uses only its three foreground vector faces.

Mask adapted from the [pinned source](https://d2lang.com/img/d2_graphic.svg). No separate artwork licence verified.
Colour SVG unchanged: [pinned source](https://d2lang.com/img/d2_graphic.svg).

### PostgreSQL (`postgres.svg`)

Simple Icons mark; CC0 1.0.

Mask adapted from the [pinned source](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/postgresql.svg). CC0 1.0 Universal; https://creativecommons.org/publicdomain/zero/1.0/

### Prime Agent (`prime-agent.svg`)

Prime Intellect. The mask uses the symbol from the official Prime Intellect website logo.

Mask adapted from the [pinned source](https://primeintellect.ai/backgrounds/refactor/logo.svg). No separate artwork licence or reuse terms found on the vendor site; the source is retained unaltered as a mask input, with the corporate symbol used as a monochrome mask.

### GitButler (`but.svg`, `colour/but.svg`)

GitButler. Official mint favicon; use the bowtie shape as the mask.

Mask adapted from the [pinned source](https://gitbutler.com/favicon/favicon.svg). No separate artwork licence verified.
Colour SVG unchanged: [pinned source](https://gitbutler.com/favicon/favicon.svg).

### fx (`fx.svg`)

Anton Medvedev / fx. The first-party logo shows rainbow braces around black letters; the mask keeps both braces and the lettering.

Mask adapted from the [pinned source](https://fx.wtf/img/logo.svg). No separate artwork licence verified.

### Crystal (`crystal.svg`)

Crystal project’s official icon from its media page. The icon is supplied as a solid black mark.

Mask adapted from the [pinned source](https://crystal-lang.org/assets/media/crystal_icon.svg). No separate artwork licence verified.

### Eleventy (`eleventy.svg`)

Eleventy project; no separate creator credit verified.

Mask adapted from the [pinned source](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/eleventy.svg). Simple Icons collection CC0-1.0; underlying artwork licence not established.

### Gradle (`gradle.svg`, `colour/gradle.svg`)

Gradle Build Tool elephant on gradle.org. The mask is that elephant, not the Develocity mark.

Mask adapted from the [pinned source](https://gradle.org/assets/icon/safari-pinned-tab.svg). No separate artwork licence verified.
Colour SVG unchanged: [pinned source](https://gradle.org/assets/icon/safari-pinned-tab.svg).
[Source terms](https://gradle.com/brand/): “All permitted use of the Gradle Marks must respect our brand guidelines and comply with the Gradle Technologies Trademark Usage Guidelines and our Terms of Use.”
The restriction is recorded; this inclusion does not imply authorization or endorsement.

### VitePress (`vitepress.svg`, `colour/vitepress.svg`)

Copyright (c) 2019-present, Yuxi (Evan) You, from repository MIT licence.

Mask adapted from the [pinned source](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/vitepress.svg). Simple Icons collection CC0-1.0; underlying artwork licence not established.
Colour SVG unchanged: [pinned source](https://raw.githubusercontent.com/vuejs/vitepress/f7aef3ca23dae39e226c85d7bb2579dbf7c758f3/art/vitepress-logo-mini.svg).

### Nix (`nix.svg`, `colour/nix.svg`)

Nix project / NixOS Foundation. The snowflake is the project’s mark, here used for the nix CLI.

Mask adapted from the [pinned source](https://brand.nixos.org/logos/nixos-logomark-black-flat-minimal.svg). CC-BY-4.0 as recorded by Simple Icons for the same official black Nix snowflake. No separate licence statement located for the exact older colour SVG.
Colour SVG unchanged: [pinned source](https://raw.githubusercontent.com/NixOS/nixos-artwork/9d2cdedd73d64a068214482902adea3d02783ba8/logo/nix-snowflake-colours.svg).

### Vitest (`vitest.svg`, `colour/vitest.svg`)

VoidZero’s community design resources; CC BY-NC-SA 4.0.

Mask adapted from the [pinned source](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/vitest.svg). CC BY-NC-SA 4.0
Colour SVG unchanged: [pinned source](https://raw.githubusercontent.com/voidzero-dev/community-design-resources/6395a5db8e726625f36483d1cd64f6dcd210d3c5/brand-assets/vitest/vitest-icon-color-bracketless.svg).
[Source terms](https://raw.githubusercontent.com/voidzero-dev/community-design-resources/6395a5db8e726625f36483d1cd64f6dcd210d3c5/LICENSE): “All assets in this repository are licensed under CC BY-NC-SA 4.0 and may not be used for commercial purposes, promotional activities, endorsement, or to imply partnership or affiliation without explicit permission.”
The restriction is recorded; this inclusion does not imply authorization or endorsement.
Design artwork is under [CC BY-NC-SA 4.0](https://creativecommons.org/licenses/by-nc-sa/4.0/); no additional commercial distribution permission was verified. The mask adaptation is under the same terms.

### Coder (`coder.svg`)

Coder project, site/static/favicons/favicon-light.svg

Mask adapted from the [pinned source](https://raw.githubusercontent.com/coder/coder/e5db9547f2250a452f905aaa57326b289987aadd/site/static/favicons/favicon-light.svg). No artwork-specific licence verified.

### Nomad (`nomad.svg`)

Nomad project or trademark owner; no separate creator credit verified.

Mask adapted from the [pinned source](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/nomad.svg). No icon-specific licence recorded in Simple Icons metadata; Simple Icons is CC0 but warns individual icons may not be.

### Vercel (`vercel.svg`)

Simple Icons mark; CC0 1.0.

Mask adapted from the [pinned source](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/vercel.svg). CC0 1.0 Universal; https://creativecommons.org/publicdomain/zero/1.0/

### Skaffold (`skaffold.svg`)

Skaffold project.

Mask adapted from the [pinned source](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/skaffold.svg). No artwork-specific licence recorded.

### Packer (`packer.svg`)

Simple Icons mark; CC0 1.0.

Mask adapted from the [pinned source](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/packer.svg). CC0 1.0 Universal; https://creativecommons.org/publicdomain/zero/1.0/

### E2B (`e2b.svg`)

E2B. The docs favicon is black and white; the mask keeps the E2B glyph and removes the black tile.

Mask adapted from the [pinned source](https://mintcdn.com/e2b/uddn8UjXXXb9b3Jk/favicon.svg?fit=max&auto=format&n=uddn8UjXXXb9b3Jk&q=85&s=037067ab6ac074ce67e56be6f6d7c6ba). No separate artwork licence verified.

### pytest (`pytest.svg`, `colour/pytest.svg`)

Copyright (c) 2016-2017 Vasily Kuznetsov and others. CC BY-SA 4.0; the mask adaptation uses the same licence.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/pytest-dev/design/7d3f9708bf9ad727d67bcf303d70587f009a1e58/pytest_logo/pytest_logo_notext.svg). CC BY-SA 4.0
Colour SVG unchanged: [pinned source](https://raw.githubusercontent.com/pytest-dev/design/7d3f9708bf9ad727d67bcf303d70587f009a1e58/pytest_logo/pytest_logo_notext.svg).
[Source terms](https://raw.githubusercontent.com/pytest-dev/design/7d3f9708bf9ad727d67bcf303d70587f009a1e58/LICENSE): “This work is licensed under the Creative Commons Attribution-ShareAlike 4.0 International License.”
The mask adaptation is offered under [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/), with the original source and creator credit in both copies.

### Omnigent (`omnigent.svg`, `colour/omnigent.svg`)

Omnigent / Databricks. Official full colour star, with the main pink body as the mono silhouette.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/omnigent-ai/omnigent/9ddda6866f6ebb8977fe2d1f366c1c8256b9192f/docs/images/omnigent-logo.svg). No separate artwork licence verified.
Colour SVG unchanged: [pinned source](https://raw.githubusercontent.com/omnigent-ai/omnigent/9ddda6866f6ebb8977fe2d1f366c1c8256b9192f/docs/images/omnigent-logo.svg).

### Dart (`dart.svg`, `colour/dart.svg`)

Dart is a trademark of Google LLC.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/simple-icons/simple-icons/16.40.0/icons/dart.svg). CC0-1.0 per Simple Icons package licence, subject to its explicit reservation of trademark rights.
Colour SVG unchanged: [pinned source](https://raw.githubusercontent.com/dart-lang/site-shared/95acd320f34a54798b580986727c0a36bf98fb8f/src/_assets/image/dart/logo/default.svg).
[Source terms](https://dart.dev/brand): “Don't alter, distort, or modify the Dart trademarks in any way.”
The restriction is recorded; this inclusion does not imply authorization or endorsement.

### Kakoune (`kak.svg`, `colour/kak.svg`)

Kakoune project. The colour file is the original multicolour K, and the mask is the source-derived silhouette.

Mask adapted from the [pinned source](https://kakoune.org/img/kakoune_logo.svg). No separate artwork licence verified.
Colour SVG unchanged: [pinned source](https://kakoune.org/img/kakoune_logo.svg).

### Polar CLI (`polar.svg`)

Polar.sh. Original solid black standalone mark from the vendor press-kit ZIP.

Mask adapted from the [pinned source](https://polar.sh/assets/brand/polar_brand.zip). No separate artwork licence verified.

### Hunk (`hunk.svg`)

Modem / Hunk. Official standalone monochrome mark from the upstream brand package.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/modem-dev/hunk/768a02a5cf31fb1e747909e76b223b11691f25c9/website/public/brand/logo-mark.svg). No separate artwork licence verified.

### PDM (`pdm.svg`, `colour/pdm.svg`)

Copyright (c) 2019-present Frost Ming, from repository MIT licence.

Mask adapted from the [pinned source](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/pdm.svg). Simple Icons collection CC0-1.0; underlying artwork licence not established.
Colour SVG unchanged: [pinned source](https://raw.githubusercontent.com/pdm-project/pdm/68abaae63e8d8fc8eb0c101285fd7dcb5cd9798a/docs/docs/assets/logo.svg).

### MariaDB client (`mariadb.svg`)

Simple Icons mask. The Simple Icons package is CC0, and its disclaimer says an icon without a recorded licence is not thereby CC0.

Mask adapted from the [pinned source](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/mariadb.svg). Simple Icons package CC0 1.0; icon-level licence not stated in local metadata. https://github.com/simple-icons/simple-icons/blob/16.40.0/LICENSE.md
[Source terms](https://mariadb.com/about-us/logos/): “Do not change the color of the MariaDB logo, only use the versions provided on this page.”
The restriction is recorded; this inclusion does not imply authorization or endorsement.

### Kimi Code (`kimi.svg`)

Simple Icons 16.40.0; upstream source: https://moonshotai.github.io/Branding-Guide

Mask adapted from the [pinned source](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/kimi.svg). CC0-1.0 (Simple Icons 16.40.0; package LICENSE.md)

### Chef Infra Client (`chef.svg`)

Simple Icons mask. The Simple Icons package is CC0, and its disclaimer says an icon without a recorded licence is not thereby CC0.

Mask adapted from the [pinned source](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/chef.svg). Simple Icons package CC0 1.0; icon-level licence not stated in local metadata. https://github.com/simple-icons/simple-icons/blob/16.40.0/LICENSE.md

### Pixi (`pixi.svg`, `colour/pixi.svg`)

Prefix.dev / Pixi. The original puzzle-and-wand SVG is unchanged. The mask uses the clipped puzzle outline, without interior decoration.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/prefix-dev/pixi/e6f3246d15640a9c2526e05be2d5792ad2473011/docs/assets/pixi-logo.svg). No separate artwork licence verified.
Colour SVG unchanged: [pinned source](https://raw.githubusercontent.com/prefix-dev/pixi/e6f3246d15640a9c2526e05be2d5792ad2473011/docs/assets/pixi-logo.svg).

### Puppet (`puppet.svg`)

Puppet project.

Mask adapted from the [pinned source](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/puppet.svg). No artwork-specific licence recorded.

### Sanity CLI (`sanity.svg`)

Sanity. Current official standalone symbol from sanity.io; narrower than the wordmark.

Mask adapted from the [pinned source](https://www.sanity.io/_astro/sanity-symbol.Dxy7bqHT.svg). No separate artwork licence verified.

### Mistral Vibe (`mistral-vibe.svg`)

mistral-vibe first-party artwork from its upstream repository.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/mistralai/mistral-vibe/0634fdb8368ad71b1f52597c2ad82339f5163d87/distribution/zed/icons/mistral_vibe.svg). Repository Apache-2.0; no artwork-specific trademark grant found.

### Wrangler (`cloudflare.svg`)

Wrangler project or trademark owner; no separate creator credit verified.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/simple-icons/simple-icons/16.40.0/icons/cloudflare.svg). No Simple Icons artwork licence recorded.
[Source terms](https://www.cloudflare.com/trademark/): “You may not modify Cloudflare trademarks, abbreviate them, or combine them with any other symbols, words, or images.”
The restriction is recorded; this inclusion does not imply authorization or endorsement.

### HashiCorp Waypoint (`waypoint.svg`)

HashiCorp Waypoint project. The original UI mark uses currentColor; the mask keeps its geometry.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/hashicorp/waypoint/b81cf848b44f57b95cb2e9766839582cc625d9c2/ui/public/images/brand.svg). No separate artwork licence verified.

### Azure CLI (`azure.svg`, `colour/azure.svg`)

Microsoft Azure. The Azure docs mark identifies its first-party az CLI; it is not the Azure Cloud Shell icon.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/MicrosoftDocs/azure-docs/9c699e39ec2a57112d22fbfac8aa6b2ac46b9fb2/articles/media/index/azure.svg). No separate artwork licence verified.
Colour SVG unchanged: [pinned source](https://raw.githubusercontent.com/MicrosoftDocs/azure-docs/9c699e39ec2a57112d22fbfac8aa6b2ac46b9fb2/articles/media/index/azure.svg).
[Source terms](https://www.microsoft.com/en-us/legal/intellectualproperty/trademarks): “Don’t use Microsoft’s Brand Assets in the name of your business, product, service, app, domain name, social media account, other offering, or business indicator.”
The restriction is recorded; this inclusion does not imply authorization or endorsement.

### Buck2 (`buck2.svg`, `colour/buck2.svg`)

Meta / Buck2 project, official Buck2 docs mark.

Mask adapted from the [pinned source](https://buck2.build/img/logo.svg). No separate artwork licence verified.
Colour SVG from the [pinned source](https://buck2.build/img/logo.svg), with the editor’s export paths and DPI settings removed. The drawing is unchanged.

### Kiro CLI (`kiro.svg`, `colour/kiro.svg`)

AWS Kiro. The website’s original purple/white SVG is unmodified. The mask keeps the ghost and the two eye cutouts.

Mask adapted from the [pinned source](https://kiro.dev/icon.svg?fe599162bb293ea0). No separate artwork licence verified.
Colour SVG unchanged: [pinned source](https://kiro.dev/icon.svg?fe599162bb293ea0).

### moon (`moon.svg`)

moon project or trademark owner; no separate creator credit verified.

Mask adapted from the [pinned source](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/moonrepo.svg). No icon-specific licence recorded in Simple Icons metadata; Simple Icons is CC0 but warns individual icons may not be.

### Boundary (`boundary.svg`, `colour/boundary.svg`)

HashiCorp Boundary. The logo contains a product symbol and white label; the fitted mask uses only the red symbol.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/hashicorp/boundary-ui/25d78b2fc52929fae7dcdc08def5752781fc42ef/addons/core/public/logo-app.svg). No separate artwork licence verified.
Colour SVG from the [pinned source](https://raw.githubusercontent.com/hashicorp/boundary-ui/25d78b2fc52929fae7dcdc08def5752781fc42ef/addons/core/public/logo-app.svg), with its `viewBox` moved to centre the symbol in the drawn square.

### Nextflow (`nextflow.svg`)

Nextflow project or trademark owner; no separate creator credit verified.

Mask adapted from the [pinned source](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/nextflow.svg). No icon-specific licence recorded in Simple Icons metadata; Simple Icons is CC0 but warns individual icons may not be.

### .NET (`dotnet.svg`)

.NET project or trademark owner; no separate creator credit verified.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/simple-icons/simple-icons/16.40.0/icons/dotnet.svg). CC0-1.0 per Simple Icons package licence, subject to its explicit reservation of trademark rights.

### Ember CLI (`ember.svg`, `colour/ember.svg`)

Ember is a trademark of Tilde Inc.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/ember-learn/ember-website/59e6c2baa4323659d65d9e635e2c505af9d41ec8/public/images/brand/ember-e-circle-icon-1c-on-light-bg.svg). No artwork-specific licence recorded.
Colour SVG unchanged: [pinned source](https://raw.githubusercontent.com/ember-learn/ember-website/59e6c2baa4323659d65d9e635e2c505af9d41ec8/public/images/brand/ember-e-circle-icon-4c.svg).
[Source terms](https://emberjs.com/logos/): “They may not be manipulated in any way, and may never be incorporated into other logos.”
The restriction is recorded; this inclusion does not imply authorization or endorsement.

### Cloud Native Buildpacks (`pack.svg`)

CNCF Cloud Native Buildpacks, official artwork repository. The original black icon supplies its fitted mask.

Cloud Native Buildpacks is a trademark of The Linux Foundation.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/cncf/artwork/99e5ecd550bc065e5af27e55e9e64652ad6f6111/projects/buildpacks/icon/black/buildpacks-icon-black.svg). No separate artwork licence verified.
[Source terms](https://www.linuxfoundation.org/legal/trademark-usage): “Do not use logos or names of The Linux Foundation in any commercial or marketing context other than as expressly permitted in this policy unless you have obtained explicit written permission from The Linux Foundation to do so.”
The restriction is recorded; this inclusion does not imply authorization or endorsement.

### MiniMax Code (`minimax-code.svg`, `colour/minimax-code.svg`)

MiniMax. First-party vendor waveform symbol from the MiniMax-AI/MiniMax-01 repository; used to identify MiniMax Code.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/MiniMax-AI/MiniMax-01/57cf223b177e99636c7711a0f179e9fdc9c38e8a/figures/minimax.svg). No artwork-specific licence established for the MiniMax vendor drawing. MiniMax Code’s separate MIT software licence is not an artwork grant.
Colour SVG unchanged: [pinned source](https://raw.githubusercontent.com/MiniMax-AI/MiniMax-01/57cf223b177e99636c7711a0f179e9fdc9c38e8a/figures/minimax.svg).

### Stripe CLI (`stripe.svg`, `colour/stripe.svg`)

Stripe. The official site’s compact Stripe app tile is unchanged; only its white symbol is fitted for mono mode.

Mask adapted from the [pinned source](https://images.stripeassets.com/fzn2n1nzq965/1hgcBNd12BfT9VLgbId7By/01d91920114b124fb4cf6d448f9f06eb/favicon.svg). No separate artwork licence verified.
Colour SVG unchanged: [pinned source](https://images.stripeassets.com/fzn2n1nzq965/1hgcBNd12BfT9VLgbId7By/01d91920114b124fb4cf6d448f9f06eb/favicon.svg).
[Source terms](https://stripe.com/newsroom/information): “All Stripe trademarks, logos, or other brand elements are subject to Stripe’s Marks Usage Agreement.”
The restriction is recorded; this inclusion does not imply authorization or endorsement.

### Netlify CLI (`netlify.svg`)

Netlify CLI project or trademark owner; no separate creator credit verified.

Mask adapted from the [pinned source](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/netlify.svg). No icon-specific licence recorded in Simple Icons metadata; Simple Icons is CC0 but warns individual icons may not be.
[Source terms](https://www.netlify.com/about/#brand-assets): “Please do not modify or change the resources.”
The restriction is recorded; this inclusion does not imply authorization or endorsement.

### Proto (`proto.svg`)

Moonrepo. Official docs symbol with the orbit around the larger disc, which the Proto docs use.

Mask adapted from the [pinned source](https://moonrepo.dev/img/favicon.svg). No separate artwork licence verified.

### R (`r.svg`, `colour/r.svg`)

© 2016 The R Foundation. CC BY-SA 4.0; mask adaptation under the same terms.

Mask adapted from the [pinned source](https://cdn.jsdelivr.net/npm/simple-icons@16.40.0/icons/r.svg). CC BY-SA 4.0 (upstream also offers GPL-2/GPL-3; use the CC option)
Colour SVG unchanged: [pinned source](https://svn.r-project.org/R/tags/R-4-5-2/doc/html/Rlogo.svg).
[Source terms](https://www.r-project.org/logo/): “You can distribute the logo under the terms of the Creative Commons Attribution-ShareAlike 4.0 International license (CC-BY-SA 4.0) or (at your option) the GNU General Public License version 2 (GPL‑2) or version 3 (GPL‑3).”
The mask adaptation is offered under [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/), with the original source and creator credit in both copies.

### Buildkite Agent (`buildkite.svg`)

Buildkite Agent project or trademark owner; no separate creator credit verified.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/simple-icons/simple-icons/16.40.0/icons/buildkite.svg). No Simple Icons artwork licence recorded.

### VT Code (`vtcode.svg`)

Copyright 2025 Vinh Nguyen. The upstream resources README designates vtcode-mono.svg for terminal program registries.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/vinhnx/VTCode/c70e7f3703e51eae87014817f2daa86fd68828ed/resources/icons/vtcode-mono.svg). Apache License, Version 2.0 (repository). Upstream documents this specific mono asset for program registries.
[Source terms](https://github.com/vinhnx/VTCode/blob/c70e7f3703e51eae87014817f2daa86fd68828ed/LICENSE): “Copyright 2025 Vinh Nguyen”

### Heroku CLI (`heroku.svg`, `colour/heroku.svg`)

Salesforce / Heroku. The original purple app mark is shipped by heroku/cli. The official web icon supplies the silhouette with a negative-space H.

Mask adapted from the [pinned source](https://www.herokucdn.com/favicons/icon.svg). No separate artwork licence verified.
Colour SVG unchanged: [pinned source](https://raw.githubusercontent.com/heroku/cli/462391058b07a6eafeb956211b28e1615fcd7f97/assets/Heroku-Logo-Mark-Light-RGB.svg).
[Source terms](https://brand.heroku.com/): “The Heroku brand name is trademarked, so please handle it with care.”
The restriction is recorded; this inclusion does not imply authorization or endorsement.

### Shopify (`shopify.svg`)

Simple Icons mark; CC0 1.0.

Mask adapted from the [pinned source](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/shopify.svg). CC0 1.0 Universal; https://creativecommons.org/publicdomain/zero/1.0/
[Source terms](https://www.shopify.com/brand-assets): “To maintain the visual integrity of our logo, don't scale it below 80 pixels or 28 millimeters wide.”
The restriction is recorded; this inclusion does not imply authorization or endorsement.

### PlanetScale (`planetscale.svg`)

Simple Icons mark; CC0 1.0.

Mask adapted from the [pinned source](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/planetscale.svg). CC0 1.0 Universal; https://creativecommons.org/publicdomain/zero/1.0/

### Junie (`junie.svg`, `colour/junie.svg`)

JetBrains. Original Junie icon from META-INF/pluginIcon.svg in official Marketplace version 263.2144.30.

Mask adapted from the [pinned source](https://downloads.marketplace.jetbrains.com/files/26104/1223531/ej-263.2144.30.zip). JetBrains Junie proprietary marketplace distribution. No artwork-specific licence verified.
Colour SVG unchanged: [pinned source](https://downloads.marketplace.jetbrains.com/files/26104/1223531/ej-263.2144.30.zip).

### Modal (`modal.svg`)

Modal project or trademark owner; no separate creator credit verified.

Mask adapted from the [pinned source](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/modal.svg). No icon-specific licence recorded in Simple Icons metadata; Simple Icons is CC0 but warns individual icons may not be.

### Proton Pass CLI (`proton-pass.svg`, `colour/proton-pass.svg`)

Proton; use the Proton Pass logo directly from its CLI docs.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/ProtonPass/pass-cli/cf3395e8b9acc7b865d1477d97dd752029a30f8a/docs/public/docs/assets/logo.svg). No separate artwork licence verified.
Colour SVG unchanged: [pinned source](https://raw.githubusercontent.com/ProtonPass/pass-cli/cf3395e8b9acc7b865d1477d97dd752029a30f8a/docs/public/docs/assets/logo.svg).

### Poolside (`poolside.svg`)

Poolside. The mask is the official solid black mark from the vendor press-kit ZIP.

Mask adapted from the [pinned source](https://poolside.ai/brand/Poolside-logomark.zip). No separate artwork licence verified.

### MongoDB Shell (`mongosh.svg`)

Simple Icons mask. The Simple Icons package is CC0, and its disclaimer says an icon without a recorded licence is not thereby CC0.

Mask adapted from the [pinned source](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/mongodb.svg). Simple Icons package CC0 1.0; icon-level licence not stated in local metadata. https://github.com/simple-icons/simple-icons/blob/16.40.0/LICENSE.md
[Source terms](https://www.mongodb.com/legal/trademark-usage-guidelines): “You also may not edit, change, distort, recolor, or reconfigure our marks (including our leaf logo) – we like them how they are!”
The restriction is recorded; this inclusion does not imply authorization or endorsement.

### Snowflake (`snowflake.svg`, `colour/snowflake.svg`)

Snowflake. Exact blue snowflake bug from the official brand ZIP.

Mask adapted from the [pinned source](https://www.snowflake.com/wp-content/uploads/2021/04/Snowflake-Logo-Package.zip). No separate artwork licence verified.
Colour SVG unchanged: [pinned source](https://www.snowflake.com/wp-content/uploads/2021/04/Snowflake-Logo-Package.zip).
[Source terms](https://www.snowflake.com/brand-guidelines/): “To make sure the logo is always clear and legible, there is a minimum size requirement.”
The restriction is recorded; this inclusion does not imply authorization or endorsement.

### Autohand Code (`autohand.svg`)

Autohand AI, autohandai/code-cli at 9516cb5f8b9767a3b5be722b1ac38021d9f96fe1; first-party mark from assets/autohand-mark.svg.

Mask adapted from the [pinned source](https://github.com/autohandai/code-cli/blob/9516cb5f8b9767a3b5be722b1ac38021d9f96fe1/assets/autohand-mark.svg). Apache-2.0 repository licence; no separate mark licence identified.
[Source terms](https://github.com/autohandai/code-cli/blob/9516cb5f8b9767a3b5be722b1ac38021d9f96fe1/LICENSE): “Apache License, Version 2.0”

### Depot (`depot.svg`)

Depot. The official high-contrast light/dark favicon is monochrome; the mask is the light theme’s bare vector symbol.

Mask adapted from the [pinned source](https://depot.dev/favicon-light/favicon.svg). No separate artwork licence verified.

### Datadog CLI (`datadog.svg`)

Datadog CLI project or trademark owner; no separate creator credit verified.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/simple-icons/simple-icons/16.40.0/icons/datadog.svg). CC0-1.0 per Simple Icons package licence, subject to its explicit reservation of trademark rights.

### Render CLI (`render.svg`)

Render. Official bare mark used in the favicon; it is solid black.

Mask adapted from the [pinned source](https://render.com/icon.svg). No separate artwork licence verified.

### Factory Droid (`droid.svg`)

Factory Droid project; first-party asset.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/factory-ai/factory/ddd7d36e2577929ad1a2c1dc5b9ee04580325c3b/docs/favicon.svg). No artwork-specific licence or trademark grant verified.

### Oxide CLI (`oxide.svg`, `colour/oxide.svg`)

Oxide Computer Company. The docs app tile is unchanged; the mask keeps its foreground symbol.

Mask adapted from the [pinned source](https://docs.oxide.computer/favicon.svg). No separate artwork licence verified.
Colour SVG unchanged: [pinned source](https://docs.oxide.computer/favicon.svg).

### Vite+ (`vite-plus.svg`, `colour/vite-plus.svg`)

VoidZero Vite+ design assets. The first-party docs icon is separate from Vite’s icon.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/voidzero-dev/community-design-resources/6395a5db8e726625f36483d1cd64f6dcd210d3c5/brand-assets/vite%2B/vite%2B-icon-mono-light.svg). CC BY-NC-SA 4.0 for the pinned VoidZero design asset.
Colour SVG unchanged: [pinned source](https://raw.githubusercontent.com/voidzero-dev/vite-plus/cf69e14a5a8c4f6b4b5d55761dbd6a2884130e4e/docs/public/icon.svg).
[Source terms](https://raw.githubusercontent.com/voidzero-dev/community-design-resources/6395a5db8e726625f36483d1cd64f6dcd210d3c5/LICENSE): “All assets in this repository are licensed under CC BY-NC-SA 4.0 and may not be used for commercial purposes, promotional activities, endorsement, or to imply partnership or affiliation without explicit permission.”
The restriction is recorded; this inclusion does not imply authorization or endorsement.
The design-kit mask input is under [CC BY-NC-SA 4.0](https://creativecommons.org/licenses/by-nc-sa/4.0/). The colour file comes from the separate CLI docs pin and carries no additional artwork grant.

### Oh My Pi (`omp.svg`, `colour/omp.svg`)

Oh My Pi. Official purple-blue terminal favicon. The mask uses only the monogram path.

Mask adapted from the [pinned source](https://omp.sh/favicon.svg). No separate artwork licence verified.
Colour SVG unchanged: [pinned source](https://omp.sh/favicon.svg).

### CodeBuddy Code (`codebuddy.svg`)

Simple Icons 16.40.0; upstream source: https://www.codebuddy.cn

Mask adapted from the [pinned source](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/codebuddy.svg). CC0-1.0 (Simple Icons 16.40.0; package LICENSE.md)

### Google Cloud CLI (`gcloud.svg`)

Simple Icons mask. The Simple Icons package is CC0, and its disclaimer says an icon without a recorded licence is not thereby CC0.

Mask adapted from the [pinned source](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/googlecloud.svg). Simple Icons package CC0 1.0; icon-level licence not stated in local metadata. https://github.com/simple-icons/simple-icons/blob/16.40.0/LICENSE.md

### Android Debug Bridge (`adb.svg`)

The Android robot is reproduced or modified from work created and shared by Google and used according to terms described in the Creative Commons 3.0 Attribution License.

Mask adapted from the [pinned source](https://raw.githubusercontent.com/simple-icons/simple-icons/16.40.0/icons/android.svg). CC-BY-3.0 per Simple Icons metadata; attribution is required; trademark rights are not included in the licence.
[Source terms](https://developer.android.com/distribute/marketing-tools/brand-guidelines#android_robot): “The green Android robot can be reproduced and/or modified as long as the following Creative Commons attribution line is included in the creative:”
The upstream [CC BY 3.0](https://creativecommons.org/licenses/by/3.0/) attribution above is required in the creative, and it sits with this drawing rather than gating its selection.

### Grok Build (`grok-build.svg`)

xAI Grok; the same product-family mark on grok.com. The mask uses the two unmasked foreground paths.

Mask adapted from the [pinned source](https://grok.com/images/favicon.svg). No separate artwork licence verified.

### Devin CLI (`devin.svg`)

Cognition / Devin, official Devin docs favicon.

Mask adapted from the [pinned source](https://mintcdn.com/cognitionai/Hhrl_8XUBqA4VQ6v/logo/favicon.svg?fit=max&auto=format&n=Hhrl_8XUBqA4VQ6v&q=85&s=ab641f30c01bf5374b90b62209db569e). No separate artwork licence verified.

### IBM Bob (`ibm-bob.svg`)

IBM. Bob helmet and face outline from the official IBM Bob site favicon.

Mask adapted from the [pinned source](https://bob.ibm.com/icon.svg?v=1). No separate artwork licence verified.

### Tessl (`tessl.svg`)

Tessl. The official site’s monochrome favicon uses CSS to switch ink; the path is the mask source.

Mask adapted from the [pinned source](https://tessl.io/favicon.svg). No separate artwork licence verified.

### GLab (`glab.svg`)

GLab project or trademark owner; no separate creator credit verified.

Mask adapted from the [pinned source](https://github.com/simple-icons/simple-icons/blob/16.40.0/icons/gitlab.svg). No icon-specific licence recorded in Simple Icons metadata; Simple Icons is CC0 but warns individual icons may not be.
[Source terms](https://handbook.gitlab.com/handbook/marketing/brand-experience/trademark-guidelines/): “Use of the Logos is not permitted under these Guidelines, except for the limited purpose set out in Section 3.1. below.”
The restriction is recorded; this inclusion does not imply authorization or endorsement.

### GitLab Duo (`gitlab-duo.svg`, `colour/gitlab-duo.svg`)

Copyright (c) 2011-present GitLab Inc. Both the icon and small illustration come from the pinned GitLab SVG package.

Mask adapted from the [pinned source](https://cdn.jsdelivr.net/npm/@gitlab/svgs@3.175.0/dist/sprite_icons/tanuki-ai.svg). MIT License in the pinned @gitlab/svgs package; GitLab trademark guidelines are separate.
Colour SVG unchanged: [pinned source](https://cdn.jsdelivr.net/npm/@gitlab/svgs@3.175.0/dist/illustrations/tanuki-ai-sm.svg).
[Source terms](https://handbook.gitlab.com/handbook/marketing/brand-experience/trademark-guidelines/): “Use of the Logos is not permitted under these Guidelines, except for the limited purpose set out in Section 3.1. below.”
The restriction is recorded; this inclusion does not imply authorization or endorsement.

```
Copyright (c) 2011-present GitLab Inc.

With regard to the GitLab Software:

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in
all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN
THE SOFTWARE.

For all third party components incorporated into the GitLab Software, those
components are licensed under the original license provided by the owner of the
applicable component.
```

## Official colour SVGs

These SVGs ship unmodified alongside the masks, except where a row records
a `viewBox` change or the removal of export metadata. A policy quote may
describe terms for the project rather than the artwork. “No artwork licence
recorded” means no artwork licence was established. The marks identify the
running programs and imply no endorsement.

| File | Program | Pinned source | SHA-256 | Policy | Policy quote or artwork licence | Attribution |
| --- | --- | --- | --- | --- | --- | --- |
| `colour/argocd.svg` | Argo CD | [Source](https://raw.githubusercontent.com/cncf/artwork/c2e619cdf85e8bac090ceca7c0834c5cfedf9426/projects/argo/icon/color/argo-icon-color.svg) | `e926e477a7912364ea2f582f9cb08b04c3adf92a7b67c39693095960ed50b46a` | [Upstream policy](https://www.linuxfoundation.org/legal/trademark-usage) | “The link and all other usage of a logo of The Linux Foundation shall be done using the official versions of The Linux Foundation logos obtained from The Linux Foundation or its projects.” | Argo® is a trademark of The Linux Foundation. |
| `colour/asciinema.svg` | asciinema | [Source](https://raw.githubusercontent.com/asciinema/asciinema-logo/1c743621830c0d8c92fd0076b4f15f75b4cf79f4/logo-red.svg) | `976f0504537a25e73aaef858d78b4d13c3c25bd10d3a51d65c20aa9bd3fa01a5` | [Upstream policy](https://raw.githubusercontent.com/asciinema/asciinema-logo/1c743621830c0d8c92fd0076b4f15f75b4cf79f4/README.md) | No artwork licence recorded. | None recorded |
| `colour/btop.svg` | btop++ | [Source](https://raw.githubusercontent.com/aristocratos/btop/81e59d7b183c2fafc0b692b6c65b075279986a31/Img/icon.svg) | `fdd88bf17cf042d96a786427d1ac2bf1641510f34aee57e80508a0a781c2425d` | [Upstream policy](https://raw.githubusercontent.com/aristocratos/btop/81e59d7b183c2fafc0b692b6c65b075279986a31/LICENSE) | “You may reproduce and distribute copies of the Work or Derivative Works thereof in any medium, with or without modifications” | Apache License 2.0 for the icon under the repository licence; the licence text follows. |
| `colour/cmake.svg` | CMake | [Source](https://web.archive.org/web/20231010144843id_/https://cmake.org/wp-content/uploads/2023/08/CMake-Mark-1.svg) | `1e35e5c48316e9c1139265fc76109724fe900bfd1ce5fd52efb4f5a8b4637323` | [Upstream policy](https://www.kitware.com/press/) | No artwork licence recorded. | None recorded |
| `colour/fastlane.svg` | fastlane | [Source](https://raw.githubusercontent.com/fastlane/fastlane.tools/19ff41a6c0f27510a7a7879e6944809d40ab382e/assets/img/logo-mobile.svg) | `96c9338b42041eec42b35a6ad985c6c3d9587fcbcc4bf9e9badffdc1643cf9af` | [Upstream policy](https://raw.githubusercontent.com/fastlane/fastlane.tools/19ff41a6c0f27510a7a7879e6944809d40ab382e/LICENSE) | “The MIT license only applies to the website code itself and does not apply to the company logos.” No artwork licence recorded. | None recorded |
| `colour/flux.svg` | Flux | [Source](https://raw.githubusercontent.com/cncf/artwork/c2e619cdf85e8bac090ceca7c0834c5cfedf9426/projects/flux/icon/color/flux-icon-color.svg) | `510f51528a81ae0e317ce0634af369dad864667162707618712f2c1ad92d3165` | [Upstream policy](https://www.linuxfoundation.org/legal/trademark-usage) | “The link and all other usage of a logo of The Linux Foundation shall be done using the official versions of The Linux Foundation logos obtained from The Linux Foundation or its projects.” | Flux™ is a trademark of The Linux Foundation. |
| `colour/git.svg` | Git | [Source](https://raw.githubusercontent.com/git/git-scm.com/d17095c184ea53041839e71e579857ef502018b4/static/images/logos/downloads/Git-Icon-1788C.svg) | `1080a5430edb6278dc03e4b04efc16c8bed5b943408d648ad721a28836814220` | [Upstream policy](https://git-scm.com/community/logos) | “Git Logo by Jason Long is licensed under the Creative Commons Attribution 3.0 Unported License.” | Git Logo by Jason Long, licensed under CC BY 3.0 (https://creativecommons.org/licenses/by/3.0/). |
| `colour/hf.svg` | Hugging Face CLI | [Source](https://huggingface.co/datasets/huggingface/brand-assets/resolve/233827f481bf0f0f413795f1f3cd1b131f77e55a/hf-logo.svg) | `942cad1ccda905ac5a659dfd2d78b344fccfb84a8a3ac3721e08f488205638a0` | [Upstream policy](https://huggingface.co/brand) | “Download the official Hugging Face brand assets to use in your projects.” | None recorded |
| `colour/htop.svg` | htop | [Source](https://raw.githubusercontent.com/htop-dev/htop/03d5e4746f53bd07daf68638d714a7fec336297b/htop.svg) | `91bd25b2d2717993f6989e49bbedcadd0c9583f9b5b58a28f6d2d5e5c5e28703` | None recorded | No artwork licence recorded. | None recorded |
| `colour/hx.svg` | Helix | [Source](https://raw.githubusercontent.com/helix-editor/helix/ffcec2edeb996a0169ca50e5d3e707cf1a1fb4b4/logo.svg) | `88e1cc4119b9fff7cb4b5d7e926a72360731eab365c8d4e2b5e1efd74966f0dd` | [Upstream policy](https://github.com/helix-editor/helix/discussions/10958#discussioncomment-9775804) | “It is licensed under the MPL 2.0 license” | Helix logo by Jake Langford (@jakenvac); MPL 2.0. The licence text follows, and the Corresponding Source is the unmodified SVG at the pinned link. |
| `colour/kubectl.svg` | Kubernetes | [Source](https://raw.githubusercontent.com/cncf/artwork/c2e619cdf85e8bac090ceca7c0834c5cfedf9426/projects/kubernetes/icon/color/kubernetes-icon-color.svg) | `ff5427cfeeff39e82834ab1b4fe3ed61fc08596225a17eed56adc04f7cc1f712` | [Upstream policy](https://www.linuxfoundation.org/legal/trademark-usage) | “The link and all other usage of a logo of The Linux Foundation shall be done using the official versions of The Linux Foundation logos obtained from The Linux Foundation or its projects. Do not use logos or names of The Linux Foundation in any commercial or marketing context other than as expressly permitted in this policy unless you have obtained explicit written permission from The Linux Foundation to do so.” | Kubernetes is a registered trademark of The Linux Foundation. |
| `colour/mpv.svg` | mpv | [Source](https://raw.githubusercontent.com/mpv-player/mpv/da400ed3a9b54408d1b5112855a7281380a1ef52/etc/mpv-gradient.svg) | `bf6082c81dcc8b8c6351326b53530f461258af9ca71c4642372654eba29c598f` | [Upstream policy](https://raw.githubusercontent.com/mpv-player/mpv/da400ed3a9b54408d1b5112855a7281380a1ef52/Copyright) | “mpv as a whole is licensed under the GNU General Public License GPL version 2 or later (called GPLv2+ in this document, see LICENSE.GPL for full license text) by default, or the GNU Lesser General Public License LGPL version 2 or later (LGPLv2.1+ in this document, see LICENSE.LGPL for full license text) if built with the -Dgpl=false configure switch.” No artwork licence recorded. | None recorded |
| `colour/nvim.svg` | Neovim | [Source](https://raw.githubusercontent.com/neovim/neovim.github.io/37046d568c722d4115d6ba5fed081c83bbd096ac/static/logos/neovim-mark.svg) | `4d63e1b4de99e936dd8b3c94d5a6ce2b1e7892790030e4e2f47f8ccf9d56d27a` | [Upstream policy](https://neovim.io/) | “Neovim logo by Jason Long, CC BY 3.0.” | Neovim logo by Jason Long, https://neovim.io/, CC BY 3.0 (https://creativecommons.org/licenses/by/3.0/). |
| `colour/perl.svg` | Perl | [Source](https://raw.githubusercontent.com/metacpan/perl-assets/d942561f594feab70c7a8905d70d675c4bdd4d31/blessed/exports/perl-081-64.svg) | `22fc547bac7683a3a24a46ef5a870d97bbeeeebfd4f2bbe06f4f40b54fd333c1` | [Upstream policy](https://raw.githubusercontent.com/metacpan/perl-assets/d942561f594feab70c7a8905d70d675c4bdd4d31/README.md) | “This logo is hereby released under CC-BY.” | The Perl Logo, Copyright (c) 2024 Olaf Alders. Original camel by Zach Roszczewski, commissioned by Neil Bowers; blessed artwork by Sébastien Feugère. CC BY 4.0 (https://creativecommons.org/licenses/by/4.0/). https://perl.org. Unmodified. |
| `colour/php.svg` | PHP | [Source](https://raw.githubusercontent.com/php/web-php/b24d3106d45cc39e34ae0055386a1ae387019a20/public/images/logos/new-php-logo.svg) | `2132ce6951ad588f001d6e17d7b8d6389de2f64d659c5eeb2615551ade79a9aa` | [Upstream policy](https://www.php.net/download-logos.php) | “The author Colin Viebrock released the PHP logo as Creative Commons Attribution-Share Alike 4.0 International, feel free to reuse, do not forget the terms of use:” | PHP logo by Colin Viebrock, CC BY-SA 4.0 (https://creativecommons.org/licenses/by-sa/4.0/). Unmodified. No endorsement is implied. |
| `colour/pi.svg` | Pi | [Source](https://raw.githubusercontent.com/earendil-works/pi/902cd683f234766a8c5e47266b5036de06d4898b/apps/p4-mac/App/AppIcon.icon/Assets/pi-logo-on-light.svg) | `6d88e263d766447efcdb9b21ed64725310f72e79dca009b49859e2c7a0161de1` | [Upstream policy](https://raw.githubusercontent.com/earendil-works/pi/902cd683f234766a8c5e47266b5036de06d4898b/LICENSE) | “Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:” | Copyright (c) 2026 Earendil Inc. The MIT copyright and permission notice for the pinned repository SVG follows. |
| `colour/poetry.svg` | Poetry | [Source](https://raw.githubusercontent.com/python-poetry/website/386140f845b22a6b8f481a5395be4089c09bb14a/static/images/logo-origami.svg) | `2026941fe675c44d5678fb0bff68c4b448bcc4909fba8a924dea71781e2b6408` | None recorded | No artwork licence recorded. | None recorded |
| `colour/pre-commit.svg` | pre-commit | [Source](https://raw.githubusercontent.com/pre-commit/pre-commit.com/544b788370fa5a4f4f491c4e6636000236554cd1/logo.svg) | `a5f9a693f88bfb5125668bae14fe834b6f5dcaa9bf1d08f8d7be1483d93bf635` | None recorded | No artwork licence recorded. | None recorded |
| `colour/prettier.svg` | Prettier | [Source](https://raw.githubusercontent.com/prettier/prettier-logo/06997b307e0608ebee2044dafa0b9429d6b5a103/images/prettier-icon-clean-centred.svg) | `f3b954ed2c8badf6d7342f9e4e412dc0b7c4157b5f8fc83d71d99a750ac1775c` | [Upstream policy](https://raw.githubusercontent.com/prettier/prettier-logo/06997b307e0608ebee2044dafa0b9429d6b5a103/LICENSE) | “Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:” | Copyright 2017 James Long. The complete MIT licence from the artwork repository follows. |
| `colour/prometheus.svg` | Prometheus | [Source](https://raw.githubusercontent.com/cncf/artwork/c2e619cdf85e8bac090ceca7c0834c5cfedf9426/projects/prometheus/icon/color/prometheus-icon-color.svg) | `a96d48cc7f1c91de940dacbf30581850fd2c0ed4afaf1b0b94fb86eb1d0aef6e` | [Upstream policy](https://www.linuxfoundation.org/legal/trademark-usage) | “A logo should not be displayed with color variations, or with other elements superimposed on top of the logo.” | Prometheus is a registered trademark of The Linux Foundation. No endorsement is implied. |
| `colour/qwen-code.svg` | Qwen Code | [Source](https://raw.githubusercontent.com/QwenLM/qwen-code/bba1d089b7be813184ec0c8f7249762b185183c1/packages/desktop/bootstrap/qwen-code-logo.svg) | `24156c849c9124505e13b38c6583a9d5d85a1f57d996c324d967f480a4d88696` | [Upstream policy](https://raw.githubusercontent.com/QwenLM/qwen-code/bba1d089b7be813184ec0c8f7249762b185183c1/LICENSE) | “This License does not grant permission to use the trade names, trademarks, service marks, or product names of the Licensor, except as required for reasonable and customary use in describing the origin of the Work and reproducing the content of the NOTICE file.” | Apache-2.0, with Copyright 2026 Qwen Team from the desktop NOTICE; the licence text and that credit follow. |
| `colour/rclone.svg` | Rclone | [Source](https://raw.githubusercontent.com/rclone/rclone/9e3390b7c5cb0a16d0a2a89ae6c1cd4fb1120569/graphics/logo/svg/logo_symbol_color.svg) | `bfc8f1b25ada3a31cf3c25eb818d46c11c78717c0ca0d3d42c00f25af69b3eb5` | [Upstream policy](https://raw.githubusercontent.com/rclone/rclone/9e3390b7c5cb0a16d0a2a89ae6c1cd4fb1120569/graphics/logo/README.md) | “The logo was designed by Andreas Chlupka” No artwork licence recorded. | Logo designed by Andreas Chlupka (credit; no attribution requirement found). |
| `colour/ruby.svg` | Ruby | [Source](https://raw.githubusercontent.com/ruby/www.ruby-lang.org/b94f9f57fc88ca523a2de9cdf33a4fe8914b3da7/images/header-ruby-logo.svg) | `128ab0befae77abb5b74f6082b9b9185a0d99558d04c98b1e56de1fa65c28ce6` | [Upstream policy](https://www.ruby-lang.org/en/about/logo/) | “The Ruby logo is Copyright © 2006, Yukihiro Matsumoto. It is licensed under the terms of the Creative Commons Attribution-ShareAlike 2.5 License agreement.” | Ruby logo, Copyright © 2006 Yukihiro Matsumoto, CC BY-SA 2.5 (https://creativecommons.org/licenses/by-sa/2.5/). Unmodified. |
| `colour/ruff.svg` | Ruff | [Source](https://web.archive.org/web/20261206203427id_/https://astral.sh/static/SVG/ruff.svg) | `532673cb8e47499aa06c6eee2ddb5c6212e26cf31afcea6d93443af34371edd3` | [Upstream policy](https://astral.sh/ruff) | No artwork licence recorded. | None recorded |
| `colour/starship.svg` | Starship | [Source](https://raw.githubusercontent.com/starship/starship/f60930caab1ddd0bce316151edc8cbe59ec0868b/media/icon.svg) | `5d6a0c4b91ce00cd54c6e58d613e67fb926375fcaf46a739c7788ed6adea8bc9` | None recorded | No artwork licence recorded. | None recorded |
| `colour/syncthing.svg` | Syncthing | [Source](https://raw.githubusercontent.com/syncthing/syncthing/bdfd0f0548d2f6fc4b5500690dbd383baa3b0561/assets/logo-only.svg) | `32a59ba5e16eea315c533d38358107984049d54c8130122cd0a63480fffa80dd` | [Upstream policy](https://github.com/syncthing/syncthing/issues/8347#issuecomment-1127996095) | “If you want the simplest and most reasonable variant, take the current files and consider them MPLv2, copyright The Syncthing Authors (of which gillisig is one).” | Copyright The Syncthing Authors; MPL 2.0. The licence text follows, and the Corresponding Source is the unmodified SVG at the pinned link. |
| `colour/task.svg` | Task | [Source](https://raw.githubusercontent.com/go-task/task/ca3c0cd16a760b2832ef53d2ccaa81e22c4cea44/website/src/public/img/logo.svg) | `31bbfbd9df5d3c426b567ee3fc71f3a345dd8d6716a3220cdc5a18447acb3008` | [Upstream policy](https://raw.githubusercontent.com/go-task/task/ca3c0cd16a760b2832ef53d2ccaa81e22c4cea44/LICENSE) | “Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:” | Copyright (c) 2016 Andrey Nering. The MIT copyright and permission notice follows. |
| `colour/tilt.svg` | Tilt | [Source](https://raw.githubusercontent.com/tilt-dev/tilt/798252a38d51f1d832854b8e082118ef184feb3f/web/src/assets/svg/logo.svg) | `9c731cbd4dba77fbe9de69261a12ec226d261e94c09d1b315a1e34aad8b7adae` | [Upstream policy](https://raw.githubusercontent.com/tilt-dev/tilt/798252a38d51f1d832854b8e082118ef184feb3f/LICENSE) | “This License does not grant permission to use the trade names, trademarks, service marks, or product names of the Licensor, except as required for reasonable and customary use in describing the origin of the Work and reproducing the content of the NOTICE file.” | Tilt, Copyright 2022 Docker, Inc. Apache-2.0; the licence text and the upstream NOTICE follow. |
| `colour/uv.svg` | uv | [Source](https://raw.githubusercontent.com/astral-sh/docs/6ec88a0165249c42bc5b27b377df80884f2c62ca/site/uv/assets/logo-letter.svg) | `fc5aeabf925cbdaba99f4e86635eeef2d47a5ecd715d7994490ef9082fd12bfb` | [Upstream policy](https://github.com/astral-sh/docs#license) | “Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in uv by you, as defined in the Apache-2.0 license, shall be dually licensed as above, without any additional terms or conditions.” No artwork licence recorded. | None recorded |
| `colour/yarn.svg` | Yarn | [Source](https://raw.githubusercontent.com/yarnpkg/assets/76d30ca2aebed5b73ea8131d972218fb860bd32d/yarn-kitten-circle.svg) | `683406caba9c47fb2ea29e6ffe7fc951da41e6678e40100acb7d62073a7c64a3` | [Upstream policy](https://raw.githubusercontent.com/yarnpkg/assets/76d30ca2aebed5b73ea8131d972218fb860bd32d/README.md) | “Licensed under a Creative Commons Attribution 4.0 International (CC BY 4.0) license.” | Yarn logo, Yarn project assets, https://github.com/yarnpkg/assets/tree/76d30ca2aebed5b73ea8131d972218fb860bd32d, CC BY 4.0 (https://creativecommons.org/licenses/by/4.0/). Unmodified. |
| `colour/zig.svg` | Zig | [Source](https://raw.githubusercontent.com/ziglang/logo/6446ba8e37a0651da720d8869e1ce9264fa0c0b9/zig-mark.svg) | `c76f258549bdb645552a745ad70e3809b45c4285a5e085334ff5ed4196b2995d` | [Upstream policy](https://raw.githubusercontent.com/ziglang/logo/6446ba8e37a0651da720d8869e1ce9264fa0c0b9/README.md) | “Licensed under the Attribution-ShareAlike 4.0 International (CC BY-SA 4.0).” | Zig Project logo, CC BY-SA 4.0 (https://creativecommons.org/licenses/by-sa/4.0/), sourced from https://github.com/ziglang/logo/tree/6446ba8e37a0651da720d8869e1ce9264fa0c0b9. Unmodified; the mask adaptation is under CC BY-SA 4.0. |

| File | Program | Source and SHA-256 | Policy | Attribution |
| --- | --- | --- | --- | --- |
| `colour/flutter.svg` | Flutter | [Pinned original SVG](https://raw.githubusercontent.com/flutter/website/c843153522b2714a0d5bc7cddfbfad3a4e25879d/sites/docs/web/assets/images/branding/flutter/logo/default.svg); retrieved 2026-12-08; SHA-256 `691ca63b274074fb4713296d3125988242b340ac23b1f4476c277b3f79fd984b` | Policy `restricted`: [upstream record](https://flutter.dev/brand) — “Do not alter or use the Flutter mark in a way that may be confusing or misleading, and never use Flutter branding as the most prominent element on your page.” | Flutter is a trademark of Google LLC. |
| `colour/node.svg` | Node.js | [Pinned original SVG](https://raw.githubusercontent.com/nodejs/nodejs.org/bcdaee20ecb1c72af67fd82a0601df6284ad034f/apps/site/public/static/logos/nodejsHex.svg); retrieved 2026-12-08; SHA-256 `e4c8de546b2462ad9497679c55609701144ffacd8e18ac17a7f7f7b795de9fe7` | Policy `restricted`: [upstream record](https://trademark-policy.openjsf.org/) — “A trademark must not be altered or amended in any way.” | Node.js® is a registered trademark of the OpenJS Foundation; unmodified official logo. |
| `colour/playwright.svg` | Playwright | [Pinned original SVG](https://raw.githubusercontent.com/microsoft/playwright/a859fdd96a2cecded7311f00f6fa09b40b1c49b9/packages/trace-viewer/public/playwright-logo.svg); retrieved 2026-12-08; SHA-256 `6b0a4367bdeab10995bc239278f04c68c10e48adbec15e799e01909a0d66dcb9` | Policy `restricted`: [upstream record](https://www.microsoft.com/en-us/legal/intellectualproperty/trademarks) — “Many uses, including our logos, app and product icons, and other designs, will require a license first.” | Microsoft Playwright. |
| `colour/bun.svg` | Bun | [Pinned original SVG](https://raw.githubusercontent.com/oven-sh/bun/ff812d42052bc5fece7521cff1965320f5f638a5/docs/logo/logo.svg); retrieved 2026-12-08; SHA-256 `6395a2d7c1700c4397d0f0bf0ad466b6d01787dc22ad0a17cb0e1d45c31463a8` | Policy `restricted`: [upstream record](https://bun.com/press-kit) — “Please don't stretch, recolour or put a hat on the bun without asking.” | Bun project; unmodified official logo. |
| `colour/storybook.svg` | Storybook | [Pinned original SVG](https://raw.githubusercontent.com/storybookjs/brand/92d14f36956244f79d5d9833386367e0e1e9bde5/icon/icon-storybook-default.svg); retrieved 2026-12-08; SHA-256 `af4c15e6af99322f18efe7334937c3c2674050bceb5c0e3447754bd78802e7c0` | Policy `permits`: [upstream record](https://raw.githubusercontent.com/storybookjs/brand/92d14f36956244f79d5d9833386367e0e1e9bde5/LICENSE) — “Permission is hereby granted , free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the followingconditions:” | Copyright (c) 2017 Storybooks. MIT License. |
| `colour/vite.svg` | Vite | [Pinned original SVG](https://raw.githubusercontent.com/voidzero-dev/community-design-resources/6395a5db8e726625f36483d1cd64f6dcd210d3c5/brand-assets/vite/vite-icon-color-bracketless.svg); retrieved 2026-12-08; SHA-256 `83da26745c88cb90bd2e558205ef6f0f4699e03ca6132b17f110f056cf1a41a0` | Policy `restricted`: [upstream record](https://raw.githubusercontent.com/voidzero-dev/community-design-resources/6395a5db8e726625f36483d1cd64f6dcd210d3c5/LICENSE) — “All assets in this repository are licensed under CC BY-NC-SA 4.0 and may not be used for commercial purposes, promotional activities, endorsement, or to imply partnership or affiliation without explicit permission.” | VoidZero community design resources. |
| `colour/swift.svg` | Swift | [Pinned original SVG](https://raw.githubusercontent.com/swiftlang/swift-org-website/18f1b990f3e1d6f4631f4734ff629764b3a470d5/assets/images/icon-swift-color.svg); retrieved 2026-12-08; SHA-256 `4565db9bb08e4f5293e620745db77dc98ec952a7be1bdcd83161719abbe2f108` | Policy `silent`: no separate policy found | Swift project / Swift.org. |
| `colour/webpack.svg` | webpack | [Pinned original SVG](https://raw.githubusercontent.com/webpack/media/3fff8f411dd08b821ca85b71ce72d5929348d56e/logo/icon-square-small.svg); retrieved 2026-12-08; SHA-256 `cb93714594afc43375c58a16d4d2547a9160b79ee131a02efdd07cd292cc66bc` | Policy `restricted`: [upstream record](https://raw.githubusercontent.com/webpack/media/3fff8f411dd08b821ca85b71ce72d5929348d56e/LICENSE) — “Use of the webpack name and logo are subject to the terms of the JS Foundation Trademark Policy which is available at https://trademark-policy.openjsf.org/” | Webpack® is a registered trademark of the OpenJS Foundation; logo from the pinned webpack media repository. |
| `colour/nuxt.svg` | Nuxt | [Pinned original SVG](https://raw.githubusercontent.com/nuxt/nuxt.com/b018927cf8017cb953cbf30fef0ab64d9aab5213/public/assets/design-kit/icon-green.svg); retrieved 2026-12-08; SHA-256 `98702951c2ceccbfb92bdfa4ba0257e18fd740fb9d147d6e0b54b2f7c08002be` | Policy `silent`: no separate policy found | Nuxt project; no separate creator credit verified. |
| `colour/etcdctl.svg` | etcdctl | [Pinned original SVG](https://raw.githubusercontent.com/cncf/artwork/99e5ecd550bc065e5af27e55e9e64652ad6f6111/projects/etcd/icon/color/etcd-icon-color.svg); retrieved 2026-12-08; SHA-256 `67535552e9930d1b0b9fb76db7bfe4367ec9e644badce29fb4534c05685fb723` | Policy `restricted`: [upstream record](https://www.linuxfoundation.org/legal/trademark-usage) — “A trademark should not be altered or amended in any way.” | etcd is a trademark of The Linux Foundation. |
| `colour/julia.svg` | Julia | [Pinned original SVG](https://raw.githubusercontent.com/JuliaLang/julia-logo-graphics/13d22895e5cc62d12750760f853efa5f29e33baa/images/julia-dots.svg); retrieved 2026-12-08; SHA-256 `cd3dadc41ef776bfcaf4f10b2320e07623f9dc8c9cb6d51960b47f2ec91c059c` | Policy `restricted`: [upstream record](https://raw.githubusercontent.com/JuliaLang/julia-logo-graphics/13d22895e5cc62d12750760f853efa5f29e33baa/LICENSE.md) — “You may not use the material for commercial purposes.” | Copyright © 2012–2022 Stefan Karpinski, Julia Logo Graphics. The three-dot original remains unchanged; the fitted mask is an adaptation under CC BY-NC-SA 4.0. |
| `colour/airflow.svg` | Apache Airflow | [Pinned original SVG](https://raw.githubusercontent.com/apache/airflow/9fe8f5c5b355bdde8b0259a4ffd6f62d0725efa0/registry/public/favicon.svg); retrieved 2026-12-08; SHA-256 `bf610b2742eda83ff07355f9295a41ec395bb6c7a6ef74e3f1c935c113c44d4d` | Policy `restricted`: [upstream record](https://www.apache.org/foundation/marks/) — “The VP, Brand Management, a member of the Brand Management Committee, or the relevant Apache project's VP must approve in writing all other uses of Apache Foo (and similar) graphic logos.” | Apache Airflow is a trademark of The Apache Software Foundation. No endorsement implied. |
| `colour/esbuild.svg` | esbuild | [Pinned original SVG](https://raw.githubusercontent.com/evanw/esbuild/ac542f913908d7326b65eb2e01f0559ed135a40e/images/logo.svg); retrieved 2026-12-08; SHA-256 `ea34d6ebf2f5134a776243cb83a2ca7180e2f8132ef45cf10192af9d21a50219` | Policy `silent`: no separate policy found | Copyright (c) 2020 Evan Wallace, from repository MIT licence. |
| `colour/k3s.svg` | K3s | [Pinned original SVG](https://raw.githubusercontent.com/cncf/artwork/99e5ecd550bc065e5af27e55e9e64652ad6f6111/projects/k3s/icon/color/k3s-icon-color.svg); retrieved 2026-12-08; SHA-256 `c6231341ab65571c02701703e627875b6f426ed819aad5f263f1ea8c18b8af09` | Policy `restricted`: [upstream record](https://www.linuxfoundation.org/legal/trademark-usage) — “A trademark should not be altered or amended in any way.” | K3s is a trademark of The Linux Foundation. |
| `colour/podman.svg` | Podman | [Pinned original SVG](https://raw.githubusercontent.com/cncf/artwork/99e5ecd550bc065e5af27e55e9e64652ad6f6111/projects/podman-container-tools/icon/color/podman-icon-color.svg); retrieved 2026-12-08; SHA-256 `e586b84c95b8afd3f91e48b3ac75c653a57d89bd86b25119e5c2fcb592fd9417` | Policy `restricted`: [upstream record](https://www.linuxfoundation.org/legal/trademark-usage) — “A trademark should not be altered or amended in any way.” | Podman is a trademark of The Linux Foundation. |
| `colour/jj.svg` | Jujutsu | [Pinned original SVG](https://raw.githubusercontent.com/jj-vcs/jj/24d853fea0f51bf045ab760173aa65aeb9695ba2/web/docs/public/images/jj-logo.svg); retrieved 2026-12-08; SHA-256 `36461ac6cb98c1652c3f1b40aa021635b90cd69b00199c3055e3dbb68dd32e29` | Policy `silent`: [upstream record](https://github.com/jj-vcs/jj/blob/24d853fea0f51bf045ab760173aa65aeb9695ba2/LICENSE) | Jujutsu project. Original two-bird docs tile (including its upstream background) and separate silhouettes fitted as a mask. |
| `colour/k6.svg` | Grafana k6 | [Pinned original SVG](https://raw.githubusercontent.com/grafana/k6/9ef3a72591c74af04a930f83e3b12cfa0f09841d/assets/logo.svg); retrieved 2026-12-08; SHA-256 `36136e114b6418cea0fc289915b2920e252084cd507e01b5d09c1513e09391de` | Policy `silent`: no separate policy found | Grafana k6 project, assets/logo.svg |
| `colour/crush.svg` | Crush | [Pinned original SVG](https://raw.githubusercontent.com/charmbracelet/crush/c534c311316d4001d59191fdb32da04ceadde1e8/internal/cmd/stats/heartbit.svg); retrieved 2026-12-08; SHA-256 `18dbd031c970bd501f8e420896f4bf34b27bd2c460352286384f33cb61aad21f` | Policy `restricted`: [upstream record](https://github.com/charmbracelet/crush/blob/c534c311316d4001d59191fdb32da04ceadde1e8/LICENSE.md) — “Except for displaying the License Details and identifying us as the origin of the Software, you have no right under these Terms and Conditions to use our trademarks, trade names, service marks or product names.” | Copyright 2025-2026 Charmbracelet, Inc. The original heartbit drawing comes from the Crush repository. |
| `colour/kilo.svg` | Kilo | [Pinned original SVG](https://raw.githubusercontent.com/Kilo-Org/kilocode/e7196efd2bf5603f177ad3883f48a9f796db0a10/packages/kilo-docs/public/favicon/favicon.svg); retrieved 2026-12-08; SHA-256 `5b537e31ef6037cadc434390c5d38687b3752c37ea8c4e2a09b9d62b4fae4c78` | Policy `silent`: no separate policy found | kilo first-party artwork from its upstream repository. |
| `colour/eslint.svg` | ESLint | [Pinned original SVG](https://raw.githubusercontent.com/openjs-foundation/artwork/3816245ebbf4707bdafde748350ac8476b6b5b62/projects/eslint/eslint-icon-color.svg); retrieved 2026-12-08; SHA-256 `d96c71d7bdb14418d9a0390a07e58a068bba42c8024ee1328f0eebf40c2be859` | Policy `restricted`: [upstream record](https://trademark-policy.openjsf.org/) — “A trademark must not be altered or amended in any way.” | ESLint® is a registered trademark of the OpenJS Foundation; no endorsement implied. |
| `colour/biome.svg` | Biome | [Pinned original SVG](https://raw.githubusercontent.com/biomejs/resources/8829f6bb708d202ea6e796a0077503a0a35552ff/svg/icon-light-transparent.svg); retrieved 2026-12-08; SHA-256 `4c4cbf34beb4941b085d4982196d923adf886aa32ab8cc3cf5cd6fe3d38b19a2` | Policy `permits`: [upstream record](https://raw.githubusercontent.com/biomejs/resources/8829f6bb708d202ea6e796a0077503a0a35552ff/LICENSE.md) — “Biome by Alexandru-Ștefan Gârleanu, Biome Core Contributors and Maintainers is licensed under Attribution-ShareAlike 4.0 International” | Alexandru-Ștefan Gârleanu, Biome Core Contributors and Maintainers. CC BY-SA 4.0; the mask adaptation uses the same licence. |
| `colour/d2.svg` | D2 | [Pinned original SVG](https://d2lang.com/img/d2_graphic.svg); retrieved 2026-12-08; SHA-256 `2c58ea242ca14d147e150554e124af25194c9281587c0cb5ce5477adfe3717d6` | Policy `silent`: no separate policy found | Terrastruct D2 project. The official homepage identifies this SVG as its D2 logo. The monochrome construction uses only its three foreground vector faces. |
| `colour/but.svg` | GitButler | [Pinned original SVG](https://gitbutler.com/favicon/favicon.svg); retrieved 2026-12-08; SHA-256 `c6d5b8a1c2c40d7899038d6a25c37236b94799a59eea83e39edd1c38cf682147` | Policy `silent`: no separate policy found | GitButler. Official mint favicon; use the bowtie shape as the mask. |
| `colour/gradle.svg` | Gradle | [Pinned original SVG](https://gradle.org/assets/icon/safari-pinned-tab.svg); retrieved 2026-12-08; SHA-256 `a53799367ce6970d365b400da901d92a0d00f021ecb8c764afba2a8bbe6429d1` | Policy `restricted`: [upstream record](https://gradle.com/brand/) — “All permitted use of the Gradle Marks must respect our brand guidelines and comply with the Gradle Technologies Trademark Usage Guidelines and our Terms of Use.” | Gradle Build Tool elephant on gradle.org. The mask is that elephant, not the Develocity mark. |
| `colour/vitepress.svg` | VitePress | [Pinned original SVG](https://raw.githubusercontent.com/vuejs/vitepress/f7aef3ca23dae39e226c85d7bb2579dbf7c758f3/art/vitepress-logo-mini.svg); retrieved 2026-12-08; SHA-256 `f5c3dcbcdd8ba0af2fd237e6c11aa68217d6073b80807fb37865c7495d0352f3` | Policy `silent`: no separate policy found | Copyright (c) 2019-present, Yuxi (Evan) You, from repository MIT licence. |
| `colour/nix.svg` | Nix | [Pinned original SVG](https://raw.githubusercontent.com/NixOS/nixos-artwork/9d2cdedd73d64a068214482902adea3d02783ba8/logo/nix-snowflake-colours.svg); retrieved 2026-12-08; SHA-256 `e37b5a1c11e81496e9d46af04908951ada6babaa416d670aaae4934cce912eb2` | Policy `silent`: [upstream record](https://brand.nixos.org/documents/nixos-branding-guide.pdf) | Nix project / NixOS Foundation. The snowflake is the project’s mark, here used for the nix CLI. |
| `colour/vitest.svg` | Vitest | [Pinned original SVG](https://raw.githubusercontent.com/voidzero-dev/community-design-resources/6395a5db8e726625f36483d1cd64f6dcd210d3c5/brand-assets/vitest/vitest-icon-color-bracketless.svg); retrieved 2026-12-08; SHA-256 `acdc7d09db437efd37fb02efa855809c2b314d79b4ffe114df78f70d586a905e` | Policy `restricted`: [upstream record](https://raw.githubusercontent.com/voidzero-dev/community-design-resources/6395a5db8e726625f36483d1cd64f6dcd210d3c5/LICENSE) — “All assets in this repository are licensed under CC BY-NC-SA 4.0 and may not be used for commercial purposes, promotional activities, endorsement, or to imply partnership or affiliation without explicit permission.” | VoidZero’s community design resources; CC BY-NC-SA 4.0. |
| `colour/pytest.svg` | pytest | [Pinned original SVG](https://raw.githubusercontent.com/pytest-dev/design/7d3f9708bf9ad727d67bcf303d70587f009a1e58/pytest_logo/pytest_logo_notext.svg); retrieved 2026-12-08; SHA-256 `af9d2cb201a935edb3ddfa9dbc9ebf244d035dfffceb1e45678fdad32403e1b6` | Policy `permits`: [upstream record](https://raw.githubusercontent.com/pytest-dev/design/7d3f9708bf9ad727d67bcf303d70587f009a1e58/LICENSE) — “This work is licensed under the Creative Commons Attribution-ShareAlike 4.0 International License.” | Copyright (c) 2016-2017 Vasily Kuznetsov and others. CC BY-SA 4.0; the mask adaptation uses the same licence. |
| `colour/omnigent.svg` | Omnigent | [Pinned original SVG](https://raw.githubusercontent.com/omnigent-ai/omnigent/9ddda6866f6ebb8977fe2d1f366c1c8256b9192f/docs/images/omnigent-logo.svg); retrieved 2026-12-08; SHA-256 `ba05b826766c5deab89ddfcc4f16d09cb83fedbee554b52671e35c89c8f9d9fb` | Policy `silent`: no separate policy found | Omnigent / Databricks. Official full colour star, with the main pink body as the mono silhouette. |
| `colour/dart.svg` | Dart | [Pinned original SVG](https://raw.githubusercontent.com/dart-lang/site-shared/95acd320f34a54798b580986727c0a36bf98fb8f/src/_assets/image/dart/logo/default.svg); retrieved 2026-12-08; SHA-256 `c7182d85b1eed8662f1fa9e6286f286412872e2208a5c972f507534a2bbebebe` | Policy `restricted`: [upstream record](https://dart.dev/brand) — “Don't alter, distort, or modify the Dart trademarks in any way.” | Dart is a trademark of Google LLC. |
| `colour/kak.svg` | Kakoune | [Pinned original SVG](https://kakoune.org/img/kakoune_logo.svg); retrieved 2026-12-08; SHA-256 `2718481268e21ab8ac69aac0d6c5f501fccd8c73489bdc63c8fb3f9c6d6e2ff5` | Policy `silent`: no separate policy found | Kakoune project. The colour file is the original multicolour K, and the mask is the source-derived silhouette. |
| `colour/pdm.svg` | PDM | [Pinned original SVG](https://raw.githubusercontent.com/pdm-project/pdm/68abaae63e8d8fc8eb0c101285fd7dcb5cd9798a/docs/docs/assets/logo.svg); retrieved 2026-12-08; SHA-256 `4763573d59d408f33dcc73326775c40c53ca458d0e47d99ada1ad1fb397d5f2d` | Policy `silent`: no separate policy found | Copyright (c) 2019-present Frost Ming, from repository MIT licence. |
| `colour/pixi.svg` | Pixi | [Pinned original SVG](https://raw.githubusercontent.com/prefix-dev/pixi/e6f3246d15640a9c2526e05be2d5792ad2473011/docs/assets/pixi-logo.svg); retrieved 2026-12-08; SHA-256 `df29faeed127a19abacb68fdb8b89d4e0d133d7b7ed945afb1a6cf05c4966aa0` | Policy `silent`: no separate policy found | Prefix.dev / Pixi. The original puzzle-and-wand SVG is unchanged. The mask uses the clipped puzzle outline, without interior decoration. |
| `colour/azure.svg` | Azure CLI | [Pinned original SVG](https://raw.githubusercontent.com/MicrosoftDocs/azure-docs/9c699e39ec2a57112d22fbfac8aa6b2ac46b9fb2/articles/media/index/azure.svg); retrieved 2026-12-08; SHA-256 `56c8e1d2e51b07a8e7b15b173dee7f98ebe21f0dd8fd92d659d36ca9b635a8a1` | Policy `restricted`: [upstream record](https://www.microsoft.com/en-us/legal/intellectualproperty/trademarks) — “Don’t use Microsoft’s Brand Assets in the name of your business, product, service, app, domain name, social media account, other offering, or business indicator.” | Microsoft Azure. The Azure docs mark identifies its first-party az CLI; it is not the Azure Cloud Shell icon. |
| `colour/buck2.svg` | Buck2 | [Pinned original SVG](https://buck2.build/img/logo.svg); retrieved 2026-12-08; source SHA-256 `00c19095a4485d831cf90834ee4b521627b271617428f33cbb383168131e547d`; editor export paths and DPI settings removed; file SHA-256 `9af536bf6bf689c4246d47fd0491ff9cbb9036241fda7c8c5ca49499a7ab9cc0` | Policy `silent`: no separate policy found | Meta / Buck2 project, official Buck2 docs mark. |
| `colour/kiro.svg` | Kiro CLI | [Pinned original SVG](https://kiro.dev/icon.svg?fe599162bb293ea0); retrieved 2026-12-08; SHA-256 `774cbc1c7ecec8c935a6091595583d7a92fc8289d6f1db3f071c0f50c61c369f` | Policy `silent`: no separate policy found | AWS Kiro. The website’s original purple/white SVG is unmodified. The mask keeps the ghost and the two eye cutouts. |
| `colour/boundary.svg` | Boundary | [Pinned original SVG](https://raw.githubusercontent.com/hashicorp/boundary-ui/25d78b2fc52929fae7dcdc08def5752781fc42ef/addons/core/public/logo-app.svg); retrieved 2026-12-08; source SHA-256 `8dd5843d98b9096130d1483f3da70758d10a5fe91bcd9609a9d3f60e41c8ffb2`; `viewBox` moved 6.18 units left to centre the symbol; file SHA-256 `d364b698bf70be7f894874cd725b3e3c00e8a4122c9748bc7b66f5ba2dc1f590` | Policy `silent`: [upstream record](https://www.hashicorp.com/brand) | HashiCorp Boundary. The logo contains a product symbol and white label; the fitted mask uses only the red symbol. |
| `colour/ember.svg` | Ember CLI | [Pinned original SVG](https://raw.githubusercontent.com/ember-learn/ember-website/59e6c2baa4323659d65d9e635e2c505af9d41ec8/public/images/brand/ember-e-circle-icon-4c.svg); retrieved 2026-12-08; SHA-256 `1a88cd1d7497667f768d2dee3280a514c7a3ca4f791082d44513ba5e7ca349dc` | Policy `restricted`: [upstream record](https://emberjs.com/logos/) — “They may not be manipulated in any way, and may never be incorporated into other logos.” | Ember is a trademark of Tilde Inc. |
| `colour/minimax-code.svg` | MiniMax Code | [Pinned original SVG](https://raw.githubusercontent.com/MiniMax-AI/MiniMax-01/57cf223b177e99636c7711a0f179e9fdc9c38e8a/figures/minimax.svg); retrieved 2026-12-08; SHA-256 `1de341543d54099467e1c786020fe003b3a5edaf84151f31798f3e432fba9e6b` | Policy `silent`: no separate policy found | MiniMax. First-party vendor waveform symbol from the MiniMax-AI/MiniMax-01 repository; used to identify MiniMax Code. |
| `colour/stripe.svg` | Stripe CLI | [Pinned original SVG](https://images.stripeassets.com/fzn2n1nzq965/1hgcBNd12BfT9VLgbId7By/01d91920114b124fb4cf6d448f9f06eb/favicon.svg); retrieved 2026-12-08; SHA-256 `7253e3eb4657773723a696a1f4ad9c8f62794191b9f09c1359db74a51d2d3ae5` | Policy `restricted`: [upstream record](https://stripe.com/newsroom/information) — “All Stripe trademarks, logos, or other brand elements are subject to Stripe’s Marks Usage Agreement.” | Stripe. The official site’s compact Stripe app tile is unchanged; only its white symbol is fitted for mono mode. |
| `colour/r.svg` | R | [Pinned original SVG](https://svn.r-project.org/R/tags/R-4-5-2/doc/html/Rlogo.svg); retrieved 2026-12-08; SHA-256 `1498f585f2bf7c051dbcfaf66ddc41fb93da5033461057525c712cc7e191bb16` | Policy `permits`: [upstream record](https://www.r-project.org/logo/) — “You can distribute the logo under the terms of the Creative Commons Attribution-ShareAlike 4.0 International license (CC-BY-SA 4.0) or (at your option) the GNU General Public License version 2 (GPL‑2) or version 3 (GPL‑3).” | © 2016 The R Foundation. CC BY-SA 4.0; mask adaptation under the same terms. |
| `colour/heroku.svg` | Heroku CLI | [Pinned original SVG](https://raw.githubusercontent.com/heroku/cli/462391058b07a6eafeb956211b28e1615fcd7f97/assets/Heroku-Logo-Mark-Light-RGB.svg); retrieved 2026-12-08; SHA-256 `2b837b74791f2ce45ec27e97bdc1a13318abd9909fe10ed1d9f56d9c707d8746` | Policy `restricted`: [upstream record](https://brand.heroku.com/) — “The Heroku brand name is trademarked, so please handle it with care.” | Salesforce / Heroku. The original purple app mark is shipped by heroku/cli. The official web icon supplies the silhouette with a negative-space H. |
| `colour/junie.svg` | Junie | [Pinned package](https://downloads.marketplace.jetbrains.com/files/26104/1223531/ej-263.2144.30.zip) → `ej/lib/ej-263.2144.30.jar` → `META-INF/pluginIcon.svg`; retrieved 2026-12-08; SHA-256 `d04381cb4a88bb9579065a4d241a069c923067dbc0b51070da46d15a982deb6d` | Policy `silent`: [upstream record](https://www.jetbrains.com/company/brand/logos/) | JetBrains. Original Junie icon from META-INF/pluginIcon.svg in official Marketplace version 263.2144.30. |
| `colour/proton-pass.svg` | Proton Pass CLI | [Pinned original SVG](https://raw.githubusercontent.com/ProtonPass/pass-cli/cf3395e8b9acc7b865d1477d97dd752029a30f8a/docs/public/docs/assets/logo.svg); retrieved 2026-12-08; SHA-256 `5d21d82614d299fe0fe4b0851c43f176a72553bc3d854d487bb5b259938c4de8` | Policy `silent`: no separate policy found | Proton; use the Proton Pass logo directly from its CLI docs. |
| `colour/snowflake.svg` | Snowflake | [Pinned package](https://www.snowflake.com/wp-content/uploads/2021/04/Snowflake-Logo-Package.zip) → `Snowflake Logo/Digital/SVG/snowflake-bug-color-rgb.svg`; retrieved 2026-12-08; SHA-256 `08eb48481059083e81844567b33e7c3266659d1bc06fa8df76c649b155a7dff3` | Policy `restricted`: [upstream record](https://www.snowflake.com/brand-guidelines/) — “To make sure the logo is always clear and legible, there is a minimum size requirement.” | Snowflake. Exact blue snowflake bug from the official brand ZIP. |
| `colour/oxide.svg` | Oxide CLI | [Pinned original SVG](https://docs.oxide.computer/favicon.svg); retrieved 2026-12-08; SHA-256 `0f5cb072f7aad763b1a0af972a05535bc051d2240a9f60c8b74a1d105ece7094` | Policy `silent`: no separate policy found | Oxide Computer Company. The docs app tile is unchanged; the mask keeps its foreground symbol. |
| `colour/vite-plus.svg` | Vite+ | [Pinned original SVG](https://raw.githubusercontent.com/voidzero-dev/vite-plus/cf69e14a5a8c4f6b4b5d55761dbd6a2884130e4e/docs/public/icon.svg); retrieved 2026-12-08; SHA-256 `b0669622111705d31bd56de6a67ce7784bd0907b2dc7913074a9eacab4807a75` | Policy `restricted`: [upstream record](https://raw.githubusercontent.com/voidzero-dev/community-design-resources/6395a5db8e726625f36483d1cd64f6dcd210d3c5/LICENSE) — “All assets in this repository are licensed under CC BY-NC-SA 4.0 and may not be used for commercial purposes, promotional activities, endorsement, or to imply partnership or affiliation without explicit permission.” | VoidZero Vite+ design assets. The first-party docs icon is separate from Vite’s icon. |
| `colour/omp.svg` | Oh My Pi | [Pinned original SVG](https://omp.sh/favicon.svg); retrieved 2026-12-08; SHA-256 `d66cd359fe20f0fe8768082dfa741ee85fadd1d28145b5d2cf9d2243625265e9` | Policy `silent`: no separate policy found | Oh My Pi. Official purple-blue terminal favicon. The mask uses only the monogram path. |
| `colour/gitlab-duo.svg` | GitLab Duo | [Pinned original SVG](https://cdn.jsdelivr.net/npm/@gitlab/svgs@3.175.0/dist/illustrations/tanuki-ai-sm.svg); retrieved 2026-12-08; SHA-256 `f5315b515082a5fd019359615b586b5b69fe146bca59cdeaeb6ee974aeb006de` | Policy `restricted`: [upstream record](https://handbook.gitlab.com/handbook/marketing/brand-experience/trademark-guidelines/) — “Use of the Logos is not permitted under these Guidelines, except for the limited purpose set out in Section 3.1. below.” | Copyright (c) 2011-present GitLab Inc. Both the icon and small illustration come from the pinned GitLab SVG package. |

| File | Official source | Policy |
| --- | --- | --- |
| `colour/antigravity.svg` | [Pinned original SVG](https://geminicli.com/assets/logo-antigravity.svg); retrieved 2026-12-08; SHA-256 `4ac166a6bcfd2ac741ab3646067fe583494556bb860b2bcb436d8edde8fd3f01` | Policy `restricted`: [upstream record](https://partnermarketinghub.withgoogle.com/brands/google/branding-guidelines/how-to-show-googles-brand/#product-icons) — “To use a Google product icon in your work, create a Partner Marketing Hub account to find assets and request permission through our approval form. We’re in the process of redesigning our product icons, so be sure to use the most up-to-date versions.” |
| `colour/go.svg` | [Pinned archive](https://go.dev/assets/go-logos-v1.0.zip) → `Go-Logo/SVG/Go-Logo_Blue.svg`; retrieved 2026-12-08; SHA-256 `17a5ebb9fccb8f707c65418c913d282d02b3b2774ce9613bc52236f983b8fa12` | Policy `restricted`: [upstream record](https://go.dev/brand) — “Only use the Go trademark in word mark form, i.e., plain text. Do not use the Go Logo or Go as a stylized form without permission.” Permission is required for the stylized Go logo; the Gopher has separate terms. |
| `colour/jupyterlab.svg` | [Pinned original SVG](https://raw.githubusercontent.com/jupyter/design/969b623cd3b7428822a758952b8a7d6646fff658/logos/Logo%20Mark/logomark-orangebody-greyplanets/logomark-orangebody-greyplanets.svg); retrieved 2026-12-08; SHA-256 `95e108062e4f98c78736cf18f3ca7945719bae2a299ef0adc598fb68b8ba8ecc` | Policy `restricted`: [upstream record](https://jupyter.org/governance/trademarks/) — “If you are using the Jupyter name or a Jupyter logo to refer to Jupyter, that is generally allowed, and you don’t need to ask permission.” The artwork guide specifies 20 px; the trademark policy separately permits general identifying use and requires its stated credit and trademark treatment. |
| `colour/httpie.svg` | [Pinned original SVG](https://httpie.io/Images/pie-green-tile.svg); retrieved 2026-12-08; SHA-256 `ac1378968f4b768b0ef05ad858f8407d7a16c765a96f0d4d6ea9ee9cea168b61` | Policy `restricted`: [upstream record](https://httpie.io/terms#3-our-proprietary-rights) — “Use of the HTTPie Content for any purpose not expressly permitted by this Agreement is strictly prohibited.” |
| `colour/svn.svg` | [Pinned original SVG](https://raw.githubusercontent.com/apache/subversion/4abc7b13218282d058cf1a123de71fa7337f8d20/notes/logo/subversion_logo.svg); retrieved 2026-12-08; SHA-256 `4d2be3178f1488e957d356c99026831282414066fde6e981c6a644e8897c2742` | Policy `restricted`: [upstream record](https://www.apache.org/foundation/marks/) — “The VP, Brand Management, a member of the Brand Management Committee, or the relevant Apache project's VP must approve in writing all other uses of Apache Foo (and similar) graphic logos.” |
| `colour/pulumi.svg` | [Pinned original SVG](https://brand.pulumi.com/brand-assets/logos/svg/pulumi-logo-mark-color-light.svg); retrieved 2026-12-08; SHA-256 `0d3c02fdf726f61053bf51c2be17f3cb8229d2d83caf196160bdb508caeea18b` | Policy `restricted`: [upstream record](https://www.pulumi.com/trademark/) — “No adaptation or use of any kind of any of our registered trademarks or copyrights, or any other contents of this website, is allowed without the express written permission of Pulumi Corporation.” |
| `colour/kotlin.svg` | [Pinned original SVG](https://raw.githubusercontent.com/JetBrains/kotlin-web-site/0b1af3781b661c17d04cb7f35d49fd3fb245deab/blocks/main/hero/images/icons/kotlin-icon-4.svg); retrieved 2026-12-08; SHA-256 `931a03984ae3d07f8768729837cc88ad16ab578fca21f670be5ff812d190eeed` | Policy `restricted`: [upstream record](https://kotlinfoundation.org/guidelines/#iii-kotlin-icon) — “Using the icon among other programming languages icons to refer to Kotlin language” The brand guide calls for a half-height protective field. The use quote is a permitted example; product/plugin icons are separate. |
| `colour/bazel.svg` | [Pinned original SVG](https://raw.githubusercontent.com/bazelbuild/bazel/d779998eb5661e206f8e64926aab021a0bce08ba/docs/logo/Bazel_logo.svg); retrieved 2026-12-08; SHA-256 `65302b813427f5c3363762f84f8d47bb4770ee6b983494f5dc18a406e6ff04b4` | Policy `restricted`: [upstream record](https://about.google/brand-resource-center/brand-elements/#product-icons) — “To use a Google product icon in your work, create a Partner Marketing Hub account to find assets and request permission through our approval form.” |
| `colour/tsc.svg` | [Pinned original SVG](https://raw.githubusercontent.com/microsoft/TypeScript-Website/4d5141c3fdf9c241ee2f1a8cf9042c7334778924/packages/typescriptlang-org/static/branding/ts-logo-128.svg); retrieved 2026-12-08; SHA-256 `25e995fa85ae9ff6b5749f4ffeb21b2fe71d74e9b8d8db8eac4b9732cd9ef287` | Policy `restricted`: [upstream record](https://www.typescriptlang.org/branding/) — “Use the TypeScript logos for your application/product.” The quoted line is under the upstream guidance’s ‘Don’t’ heading. It is not a permission clause. |
| `colour/python.svg` | [Pinned original SVG](https://s3.dualstack.us-east-2.amazonaws.com/pythondotorg-assets/media/files/python-logo-only.svg); retrieved 2026-12-08; SHA-256 `baec8662a1461c2cacc326b54d2727cb2f1ce07ba02d00f5b826d035104f649f` | Policy `restricted`: [upstream record](https://www.python.org/psf/trademarks/) — “These logos should be used in the form provided by the PSF, and should be accompanied by a symbol for unregistered trademarks: "(TM)" or a small TM "™". This may not be removed or obscured and must always be included with the logo.” The official downloaded logo-only file omits TM. The trademark policy requires it; the wide lockup is not the selected file. The selected file is the logo-only drawing, and the catalog's Python entry and mask are unchanged. |

### Licence texts and notices for the colour SVGs

Task (`colour/task.svg`): MIT licence.

```
The MIT License (MIT)

Copyright (c) 2016 Andrey Nering

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

Prettier (`colour/prettier.svg`): MIT licence.

```
Copyright 2017 James Long

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
```

Pi (`colour/pi.svg`): MIT licence.

```
MIT License

Copyright (c) 2026 Earendil Inc.

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

Helix (`colour/hx.svg`) and Syncthing (`colour/syncthing.svg`): MPL-2.0.
The exact Corresponding Source for each logo is the unmodified SVG at its
pinned source link in the table and in the rex-ox source archive under
`crates/gui/assets/marks/colour/`.

```
Mozilla Public License Version 2.0
==================================

1. Definitions
--------------

1.1. "Contributor"
    means each individual or legal entity that creates, contributes to
    the creation of, or owns Covered Software.

1.2. "Contributor Version"
    means the combination of the Contributions of others (if any) used
    by a Contributor and that particular Contributor's Contribution.

1.3. "Contribution"
    means Covered Software of a particular Contributor.

1.4. "Covered Software"
    means Source Code Form to which the initial Contributor has attached
    the notice in Exhibit A, the Executable Form of such Source Code
    Form, and Modifications of such Source Code Form, in each case
    including portions thereof.

1.5. "Incompatible With Secondary Licenses"
    means

    (a) that the initial Contributor has attached the notice described
        in Exhibit B to the Covered Software; or

    (b) that the Covered Software was made available under the terms of
        version 1.1 or earlier of the License, but not also under the
        terms of a Secondary License.

1.6. "Executable Form"
    means any form of the work other than Source Code Form.

1.7. "Larger Work"
    means a work that combines Covered Software with other material, in
    a separate file or files, that is not Covered Software.

1.8. "License"
    means this document.

1.9. "Licensable"
    means having the right to grant, to the maximum extent possible,
    whether at the time of the initial grant or subsequently, any and
    all of the rights conveyed by this License.

1.10. "Modifications"
    means any of the following:

    (a) any file in Source Code Form that results from an addition to,
        deletion from, or modification of the contents of Covered
        Software; or

    (b) any new file in Source Code Form that contains any Covered
        Software.

1.11. "Patent Claims" of a Contributor
    means any patent claim(s), including without limitation, method,
    process, and apparatus claims, in any patent Licensable by such
    Contributor that would be infringed, but for the grant of the
    License, by the making, using, selling, offering for sale, having
    made, import, or transfer of either its Contributions or its
    Contributor Version.

1.12. "Secondary License"
    means either the GNU General Public License, Version 2.0, the GNU
    Lesser General Public License, Version 2.1, the GNU Affero General
    Public License, Version 3.0, or any later versions of those
    licenses.

1.13. "Source Code Form"
    means the form of the work preferred for making modifications.

1.14. "You" (or "Your")
    means an individual or a legal entity exercising rights under this
    License. For legal entities, "You" includes any entity that
    controls, is controlled by, or is under common control with You. For
    purposes of this definition, "control" means (a) the power, direct
    or indirect, to cause the direction or management of such entity,
    whether by contract or otherwise, or (b) ownership of more than
    fifty percent (50%) of the outstanding shares or beneficial
    ownership of such entity.

2. License Grants and Conditions
--------------------------------

2.1. Grants

Each Contributor hereby grants You a world-wide, royalty-free,
non-exclusive license:

(a) under intellectual property rights (other than patent or trademark)
    Licensable by such Contributor to use, reproduce, make available,
    modify, display, perform, distribute, and otherwise exploit its
    Contributions, either on an unmodified basis, with Modifications, or
    as part of a Larger Work; and

(b) under Patent Claims of such Contributor to make, use, sell, offer
    for sale, have made, import, and otherwise transfer either its
    Contributions or its Contributor Version.

2.2. Effective Date

The licenses granted in Section 2.1 with respect to any Contribution
become effective for each Contribution on the date the Contributor first
distributes such Contribution.

2.3. Limitations on Grant Scope

The licenses granted in this Section 2 are the only rights granted under
this License. No additional rights or licenses will be implied from the
distribution or licensing of Covered Software under this License.
Notwithstanding Section 2.1(b) above, no patent license is granted by a
Contributor:

(a) for any code that a Contributor has removed from Covered Software;
    or

(b) for infringements caused by: (i) Your and any other third party's
    modifications of Covered Software, or (ii) the combination of its
    Contributions with other software (except as part of its Contributor
    Version); or

(c) under Patent Claims infringed by Covered Software in the absence of
    its Contributions.

This License does not grant any rights in the trademarks, service marks,
or logos of any Contributor (except as may be necessary to comply with
the notice requirements in Section 3.4).

2.4. Subsequent Licenses

No Contributor makes additional grants as a result of Your choice to
distribute the Covered Software under a subsequent version of this
License (see Section 10.2) or under the terms of a Secondary License (if
permitted under the terms of Section 3.3).

2.5. Representation

Each Contributor represents that the Contributor believes its
Contributions are its original creation(s) or it has sufficient rights
to grant the rights to its Contributions conveyed by this License.

2.6. Fair Use

This License is not intended to limit any rights You have under
applicable copyright doctrines of fair use, fair dealing, or other
equivalents.

2.7. Conditions

Sections 3.1, 3.2, 3.3, and 3.4 are conditions of the licenses granted
in Section 2.1.

3. Responsibilities
-------------------

3.1. Distribution of Source Form

All distribution of Covered Software in Source Code Form, including any
Modifications that You create or to which You contribute, must be under
the terms of this License. You must inform recipients that the Source
Code Form of the Covered Software is governed by the terms of this
License, and how they can obtain a copy of this License. You may not
attempt to alter or restrict the recipients' rights in the Source Code
Form.

3.2. Distribution of Executable Form

If You distribute Covered Software in Executable Form then:

(a) such Covered Software must also be made available in Source Code
    Form, as described in Section 3.1, and You must inform recipients of
    the Executable Form how they can obtain a copy of such Source Code
    Form by reasonable means in a timely manner, at a charge no more
    than the cost of distribution to the recipient; and

(b) You may distribute such Executable Form under the terms of this
    License, or sublicense it under different terms, provided that the
    license for the Executable Form does not attempt to limit or alter
    the recipients' rights in the Source Code Form under this License.

3.3. Distribution of a Larger Work

You may create and distribute a Larger Work under terms of Your choice,
provided that You also comply with the requirements of this License for
the Covered Software. If the Larger Work is a combination of Covered
Software with a work governed by one or more Secondary Licenses, and the
Covered Software is not Incompatible With Secondary Licenses, this
License permits You to additionally distribute such Covered Software
under the terms of such Secondary License(s), so that the recipient of
the Larger Work may, at their option, further distribute the Covered
Software under the terms of either this License or such Secondary
License(s).

3.4. Notices

You may not remove or alter the substance of any license notices
(including copyright notices, patent notices, disclaimers of warranty,
or limitations of liability) contained within the Source Code Form of
the Covered Software, except that You may alter any license notices to
the extent required to remedy known factual inaccuracies.

3.5. Application of Additional Terms

You may choose to offer, and to charge a fee for, warranty, support,
indemnity or liability obligations to one or more recipients of Covered
Software. However, You may do so only on Your own behalf, and not on
behalf of any Contributor. You must make it absolutely clear that any
such warranty, support, indemnity, or liability obligation is offered by
You alone, and You hereby agree to indemnify every Contributor for any
liability incurred by such Contributor as a result of warranty, support,
indemnity or liability terms You offer. You may include additional
disclaimers of warranty and limitations of liability specific to any
jurisdiction.

4. Inability to Comply Due to Statute or Regulation
---------------------------------------------------

If it is impossible for You to comply with any of the terms of this
License with respect to some or all of the Covered Software due to
statute, judicial order, or regulation then You must: (a) comply with
the terms of this License to the maximum extent possible; and (b)
describe the limitations and the code they affect. Such description must
be placed in a text file included with all distributions of the Covered
Software under this License. Except to the extent prohibited by statute
or regulation, such description must be sufficiently detailed for a
recipient of ordinary skill to be able to understand it.

5. Termination
--------------

5.1. The rights granted under this License will terminate automatically
if You fail to comply with any of its terms. However, if You become
compliant, then the rights granted under this License from a particular
Contributor are reinstated (a) provisionally, unless and until such
Contributor explicitly and finally terminates Your grants, and (b) on an
ongoing basis, if such Contributor fails to notify You of the
non-compliance by some reasonable means prior to 60 days after You have
come back into compliance. Moreover, Your grants from a particular
Contributor are reinstated on an ongoing basis if such Contributor
notifies You of the non-compliance by some reasonable means, this is the
first time You have received notice of non-compliance with this License
from such Contributor, and You become compliant prior to 30 days after
Your receipt of the notice.

5.2. If You initiate litigation against any entity by asserting a patent
infringement claim (excluding declaratory judgment actions,
counter-claims, and cross-claims) alleging that a Contributor Version
directly or indirectly infringes any patent, then the rights granted to
You by any and all Contributors for the Covered Software under Section
2.1 of this License shall terminate.

5.3. In the event of termination under Sections 5.1 or 5.2 above, all
end user license agreements (excluding distributors and resellers) which
have been validly granted by You or Your distributors under this License
prior to termination shall survive termination.

************************************************************************
*                                                                      *
*  6. Disclaimer of Warranty                                           *
*  -------------------------                                           *
*                                                                      *
*  Covered Software is provided under this License on an "as is"       *
*  basis, without warranty of any kind, either expressed, implied, or  *
*  statutory, including, without limitation, warranties that the       *
*  Covered Software is free of defects, merchantable, fit for a        *
*  particular purpose or non-infringing. The entire risk as to the     *
*  quality and performance of the Covered Software is with You.        *
*  Should any Covered Software prove defective in any respect, You     *
*  (not any Contributor) assume the cost of any necessary servicing,   *
*  repair, or correction. This disclaimer of warranty constitutes an   *
*  essential part of this License. No use of any Covered Software is   *
*  authorized under this License except under this disclaimer.         *
*                                                                      *
************************************************************************

************************************************************************
*                                                                      *
*  7. Limitation of Liability                                          *
*  --------------------------                                          *
*                                                                      *
*  Under no circumstances and under no legal theory, whether tort      *
*  (including negligence), contract, or otherwise, shall any           *
*  Contributor, or anyone who distributes Covered Software as          *
*  permitted above, be liable to You for any direct, indirect,         *
*  special, incidental, or consequential damages of any character      *
*  including, without limitation, damages for lost profits, loss of    *
*  goodwill, work stoppage, computer failure or malfunction, or any    *
*  and all other commercial damages or losses, even if such party      *
*  shall have been informed of the possibility of such damages. This   *
*  limitation of liability shall not apply to liability for death or   *
*  personal injury resulting from such party's negligence to the       *
*  extent applicable law prohibits such limitation. Some               *
*  jurisdictions do not allow the exclusion or limitation of           *
*  incidental or consequential damages, so this exclusion and          *
*  limitation may not apply to You.                                    *
*                                                                      *
************************************************************************

8. Litigation
-------------

Any litigation relating to this License may be brought only in the
courts of a jurisdiction where the defendant maintains its principal
place of business and such litigation shall be governed by laws of that
jurisdiction, without reference to its conflict-of-law provisions.
Nothing in this Section shall prevent a party's ability to bring
cross-claims or counter-claims.

9. Miscellaneous
----------------

This License represents the complete agreement concerning the subject
matter hereof. If any provision of this License is held to be
unenforceable, such provision shall be reformed only to the extent
necessary to make it enforceable. Any law or regulation which provides
that the language of a contract shall be construed against the drafter
shall not be used to construe this License against a Contributor.

10. Versions of the License
---------------------------

10.1. New Versions

Mozilla Foundation is the license steward. Except as provided in Section
10.3, no one other than the license steward has the right to modify or
publish new versions of this License. Each version will be given a
distinguishing version number.

10.2. Effect of New Versions

You may distribute the Covered Software under the terms of the version
of the License under which You originally received the Covered Software,
or under the terms of any subsequent version published by the license
steward.

10.3. Modified Versions

If you create software not governed by this License, and you want to
create a new license for such software, you may create and use a
modified version of this License if you rename the license and remove
any references to the name of the license steward (except to note that
such modified license differs from this License).

10.4. Distributing Source Code Form that is Incompatible With Secondary
Licenses

If You choose to distribute Source Code Form that is Incompatible With
Secondary Licenses under the terms of this version of the License, the
notice described in Exhibit B of this License must be attached.

Exhibit A - Source Code Form License Notice
-------------------------------------------

  This Source Code Form is subject to the terms of the Mozilla Public
  License, v. 2.0. If a copy of the MPL was not distributed with this
  file, You can obtain one at https://mozilla.org/MPL/2.0/.

If it is not possible or desirable to put the notice in a particular
file, then You may include the notice in a location (such as a LICENSE
file in a relevant directory) where a recipient would be likely to look
for such a notice.

You may add additional accurate notices of copyright ownership.

Exhibit B - "Incompatible With Secondary Licenses" Notice
---------------------------------------------------------

  This Source Code Form is "Incompatible With Secondary Licenses", as
  defined by the Mozilla Public License, v. 2.0.
```

btop++ (`colour/btop.svg`) and Tilt (`colour/tilt.svg`): the Apache-2.0 text
in the herdr notice above is identical to the upstream licence text. The
licence does not grant separate trademark permission. The pinned btop++
revision has no root `NOTICE`. Tilt's upstream `NOTICE` follows:

```
Tilt
Copyright 2022 Docker, Inc.

This product includes software developed at Docker, Inc. (https://www.docker.com).
```

Qwen Code (`colour/qwen-code.svg`): Apache-2.0 licence from the pinned source.

```

                                 Apache License
                           Version 2.0, January 2004
                        http://www.apache.org/licenses/

   TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION

   1. Definitions.

      "License" shall mean the terms and conditions for use, reproduction,
      and distribution as defined by Sections 1 through 9 of this document.

      "Licensor" shall mean the copyright owner or entity authorized by
      the copyright owner that is granting the License.

      "Legal Entity" shall mean the union of the acting entity and all
      other entities that control, are controlled by, or are under common
      control with that entity. For the purposes of this definition,
      "control" means (i) the power, direct or indirect, to cause the
      direction or management of such entity, whether by contract or
      otherwise, or (ii) ownership of fifty percent (50%) or more of the
      outstanding shares, or (iii) beneficial ownership of such entity.

      "You" (or "Your") shall mean an individual or Legal Entity
      exercising permissions granted by this License.

      "Source" form shall mean the preferred form for making modifications,
      including but not limited to software source code, documentation
      source, and configuration files.

      "Object" form shall mean any form resulting from mechanical
      transformation or translation of a Source form, including but
      not limited to compiled object code, generated documentation,
      and conversions to other media types.

      "Work" shall mean the work of authorship, whether in Source or
      Object form, made available under the License, as indicated by a
      copyright notice that is included in or attached to the work
      (an example is provided in the Appendix below).

      "Derivative Works" shall mean any work, whether in Source or Object
      form, that is based on (or derived from) the Work and for which the
      editorial revisions, annotations, elaborations, or other modifications
      represent, as a whole, an original work of authorship. For the purposes
      of this License, Derivative Works shall not include works that remain
      separable from, or merely link (or bind by name) to the interfaces of,
      the Work and Derivative Works thereof.

      "Contribution" shall mean any work of authorship, including
      the original version of the Work and any modifications or additions
      to that Work or Derivative Works thereof, that is intentionally
      submitted to Licensor for inclusion in the Work by the copyright owner
      or by an individual or Legal Entity authorized to submit on behalf of
      the copyright owner. For the purposes of this definition, "submitted"
      means any form of electronic, verbal, or written communication sent
      to the Licensor or its representatives, including but not limited to
      communication on electronic mailing lists, source code control systems,
      and issue tracking systems that are managed by, or on behalf of, the
      Licensor for the purpose of discussing and improving the Work, but
      excluding communication that is conspicuously marked or otherwise
      designated in writing by the copyright owner as "Not a Contribution."

      "Contributor" shall mean Licensor and any individual or Legal Entity
      on behalf of whom a Contribution has been received by Licensor and
      subsequently incorporated within the Work.

   2. Grant of Copyright License. Subject to the terms and conditions of
      this License, each Contributor hereby grants to You a perpetual,
      worldwide, non-exclusive, no-charge, royalty-free, irrevocable
      copyright license to reproduce, prepare Derivative Works of,
      publicly display, publicly perform, sublicense, and distribute the
      Work and such Derivative Works in Source or Object form.

   3. Grant of Patent License. Subject to the terms and conditions of
      this License, each Contributor hereby grants to You a perpetual,
      worldwide, non-exclusive, no-charge, royalty-free, irrevocable
      (except as stated in this section) patent license to make, have made,
      use, offer to sell, sell, import, and otherwise transfer the Work,
      where such license applies only to those patent claims licensable
      by such Contributor that are necessarily infringed by their
      Contribution(s) alone or by combination of their Contribution(s)
      with the Work to which such Contribution(s) was submitted. If You
      institute patent litigation against any entity (including a
      cross-claim or counterclaim in a lawsuit) alleging that the Work
      or a Contribution incorporated within the Work constitutes direct
      or contributory patent infringement, then any patent licenses
      granted to You under this License for that Work shall terminate
      as of the date such litigation is filed.

   4. Redistribution. You may reproduce and distribute copies of the
      Work or Derivative Works thereof in any medium, with or without
      modifications, and in Source or Object form, provided that You
      meet the following conditions:

      (a) You must give any other recipients of the Work or
          Derivative Works a copy of this License; and

      (b) You must cause any modified files to carry prominent notices
          stating that You changed the files; and

      (c) You must retain, in the Source form of any Derivative Works
          that You distribute, all copyright, patent, trademark, and
          attribution notices from the Source form of the Work,
          excluding those notices that do not pertain to any part of
          the Derivative Works; and

      (d) If the Work includes a "NOTICE" text file as part of its
          distribution, then any Derivative Works that You distribute must
          include a readable copy of the attribution notices contained
          within such NOTICE file, excluding those notices that do not
          pertain to any part of the Derivative Works, in at least one
          of the following places: within a NOTICE text file distributed
          as part of the Derivative Works; within the Source form or
          documentation, if provided along with the Derivative Works; or,
          within a display generated by the Derivative Works, if and
          wherever such third-party notices normally appear. The contents
          of the NOTICE file are for informational purposes only and
          do not modify the License. You may add Your own attribution
          notices within Derivative Works that You distribute, alongside
          or as an addendum to the NOTICE text from the Work, provided
          that such additional attribution notices cannot be construed
          as modifying the License.

      You may add Your own copyright statement to Your modifications and
      may provide additional or different license terms and conditions
      for use, reproduction, or distribution of Your modifications, or
      for any such Derivative Works as a whole, provided Your use,
      reproduction, and distribution of the Work otherwise complies with
      the conditions stated in this License.

   5. Submission of Contributions. Unless You explicitly state otherwise,
      any Contribution intentionally submitted for inclusion in the Work
      by You to the Licensor shall be under the terms and conditions of
      this License, without any additional terms or conditions.
      Notwithstanding the above, nothing herein shall supersede or modify
      the terms of any separate license agreement you may have executed
      with Licensor regarding such Contributions.

   6. Trademarks. This License does not grant permission to use the trade
      names, trademarks, service marks, or product names of the Licensor,
      except as required for reasonable and customary use in describing the
      origin of the Work and reproducing the content of the NOTICE file.

   7. Disclaimer of Warranty. Unless required by applicable law or
      agreed to in writing, Licensor provides the Work (and each
      Contributor provides its Contributions) on an "AS IS" BASIS,
      WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or
      implied, including, without limitation, any warranties or conditions
      of TITLE, NON-INFRINGEMENT, MERCHANTABILITY, or FITNESS FOR A
      PARTICULAR PURPOSE. You are solely responsible for determining the
      appropriateness of using or redistributing the Work and assume any
      risks associated with Your exercise of permissions under this License.

   8. Limitation of Liability. In no event and under no legal theory,
      whether in tort (including negligence), contract, or otherwise,
      unless required by applicable law (such as deliberate and grossly
      negligent acts) or agreed to in writing, shall any Contributor be
      liable to You for damages, including any direct, indirect, special,
      incidental, or consequential damages of any character arising as a
      result of this License or out of the use or inability to use the
      Work (including but not limited to damages for loss of goodwill,
      work stoppage, computer failure or malfunction, or any and all
      other commercial damages or losses), even if such Contributor
      has been advised of the possibility of such damages.

   9. Accepting Warranty or Additional Liability. While redistributing
      the Work or Derivative Works thereof, You may choose to offer,
      and charge a fee for, acceptance of support, warranty, indemnity,
      or other liability obligations and/or rights consistent with this
      License. However, in accepting such obligations, You may act only
      on Your own behalf and on Your sole responsibility, not on behalf
      of any other Contributor, and only if You agree to indemnify,
      defend, and hold each Contributor harmless for any liability
      incurred by, or claims asserted against, such Contributor by reason
      of your accepting any such warranty or additional liability.

   END OF TERMS AND CONDITIONS

   APPENDIX: How to apply the Apache License to your work.

      To apply the Apache License to your work, attach the following
      boilerplate notice, with the fields enclosed by brackets "[]"
      replaced with your own identifying information. (Don't include
      the brackets!)  The text should be enclosed in the appropriate
      comment syntax for the file format. We also recommend that a
      file or class name and description of purpose be included on the
      same "printed page" as the copyright notice for easier
      identification within third-party archives.

  Copyright 2025 Google LLC
  Copyright 2025 Qwen

   Licensed under the Apache License, Version 2.0 (the "License");
   you may not use this file except in compliance with the License.
   You may obtain a copy of the License at

       http://www.apache.org/licenses/LICENSE-2.0

   Unless required by applicable law or agreed to in writing, software
   distributed under the License is distributed on an "AS IS" BASIS,
   WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
   See the License for the specific language governing permissions and
   limitations under the License.
```

Credit from the upstream desktop `NOTICE`:

```
Qwen Code Desktop Shell
Copyright 2026 Qwen Team
```
