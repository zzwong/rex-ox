# Program marks

rex-gui shows these marks for programs it recognises in a pane. Mask files
are named by `Program::key` in `rex_core::program`. Full-colour artwork uses
the same key under `colour/`. Lua has no mask.

Each logo is its owner's trademark. rex-gui shows it only to say which program
is running in a pane, and implies no endorsement. Every mark can be dropped or
swapped by changing this directory and `crates/gui/src/marks.rs`.

Kubernetes is a registered trademark of The Linux Foundation.
Flux™ is a trademark of The Linux Foundation.
Argo® is a trademark of The Linux Foundation.
Prometheus is a registered trademark of The Linux Foundation.
See [The Linux Foundation Trademark Usage Policy](https://www.linuxfoundation.org/legal/trademark-usage).
No endorsement is implied.

## Files

Each mask is one `<svg viewBox="0 0 24 24">` holding only black `<path>`
elements (GPUI draws the SVG as a one-colour mask). Mask conversion removes
metadata and keeps the path fill rule. The first twelve marks retain their
source path data except `herdr.svg`. The 60-mark batch and the PHP, Ruby,
Deno and Perl masks bake the source transforms, fit the drawing to the 24 × 24
square and round coordinates to three decimals. The Python mask retains the
pinned drawing's path data. The seven terminal tool and editor masks are
original drawings for rex-gui, two of them redrawn from upstream logos.
The table records details for each source.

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

## Official colour SVGs

These SVGs ship unmodified alongside the masks. A policy quote may describe
terms for the project rather than the artwork. “No artwork licence recorded”
means no artwork licence was established. The marks identify the running
programs and imply no endorsement.

| File | Program | Pinned source | SHA-256 | Policy | Policy quote or artwork licence | Attribution |
| --- | --- | --- | --- | --- | --- | --- |
| `colour/argocd.svg` | Argo CD | [Source](https://raw.githubusercontent.com/cncf/artwork/c2e619cdf85e8bac090ceca7c0834c5cfedf9426/projects/argo/icon/color/argo-icon-color.svg) | `e926e477a7912364ea2f582f9cb08b04c3adf92a7b67c39693095960ed50b46a` | [Upstream policy](https://www.linuxfoundation.org/legal/trademark-usage) | “The link and all other usage of a logo of The Linux Foundation shall be done using the official versions of The Linux Foundation logos obtained from The Linux Foundation or its projects.” | Argo® is a trademark of The Linux Foundation. |
| `colour/asciinema.svg` | asciinema | [Source](https://raw.githubusercontent.com/asciinema/asciinema-logo/1c743621830c0d8c92fd0076b4f15f75b4cf79f4/logo-red.svg) | `976f0504537a25e73aaef858d78b4d13c3c25bd10d3a51d65c20aa9bd3fa01a5` | [Upstream policy](https://raw.githubusercontent.com/asciinema/asciinema-logo/1c743621830c0d8c92fd0076b4f15f75b4cf79f4/README.md) | No artwork licence recorded. | None recorded |
| `colour/btop.svg` | btop++ | [Source](https://raw.githubusercontent.com/aristocratos/btop/81e59d7b183c2fafc0b692b6c65b075279986a31/Img/icon.svg) | `fdd88bf17cf042d96a786427d1ac2bf1641510f34aee57e80508a0a781c2425d` | [Upstream policy](https://raw.githubusercontent.com/aristocratos/btop/81e59d7b183c2fafc0b692b6c65b075279986a31/LICENSE) | “You may reproduce and distribute copies of the Work or Derivative Works thereof in any medium, with or without modifications” | Include Apache License 2.0 and preserve any notices if relying on the repository licence for the icon. |
| `colour/cmake.svg` | CMake | [Source](https://web.archive.org/web/20231010144843id_/https://cmake.org/wp-content/uploads/2023/08/CMake-Mark-1.svg) | `1e35e5c48316e9c1139265fc76109724fe900bfd1ce5fd52efb4f5a8b4637323` | [Upstream policy](https://www.kitware.com/press/) | No artwork licence recorded. | None recorded |
| `colour/fastlane.svg` | fastlane | [Source](https://raw.githubusercontent.com/fastlane/fastlane.tools/19ff41a6c0f27510a7a7879e6944809d40ab382e/assets/img/logo-mobile.svg) | `96c9338b42041eec42b35a6ad985c6c3d9587fcbcc4bf9e9badffdc1643cf9af` | [Upstream policy](https://raw.githubusercontent.com/fastlane/fastlane.tools/19ff41a6c0f27510a7a7879e6944809d40ab382e/LICENSE) | “The MIT license only applies to the website code itself and does not apply to the company logos.” No artwork licence recorded. | None recorded |
| `colour/flux.svg` | Flux | [Source](https://raw.githubusercontent.com/cncf/artwork/c2e619cdf85e8bac090ceca7c0834c5cfedf9426/projects/flux/icon/color/flux-icon-color.svg) | `510f51528a81ae0e317ce0634af369dad864667162707618712f2c1ad92d3165` | [Upstream policy](https://www.linuxfoundation.org/legal/trademark-usage) | “The link and all other usage of a logo of The Linux Foundation shall be done using the official versions of The Linux Foundation logos obtained from The Linux Foundation or its projects.” | Flux™ is a trademark of The Linux Foundation. |
| `colour/git.svg` | Git | [Source](https://raw.githubusercontent.com/git/git-scm.com/d17095c184ea53041839e71e579857ef502018b4/static/images/logos/downloads/Git-Icon-1788C.svg) | `1080a5430edb6278dc03e4b04efc16c8bed5b943408d648ad721a28836814220` | [Upstream policy](https://git-scm.com/community/logos) | “Git Logo by Jason Long is licensed under the Creative Commons Attribution 3.0 Unported License.” | Git Logo by Jason Long, licensed under CC BY 3.0 (https://creativecommons.org/licenses/by/3.0/). |
| `colour/hf.svg` | Hugging Face CLI | [Source](https://huggingface.co/datasets/huggingface/brand-assets/resolve/233827f481bf0f0f413795f1f3cd1b131f77e55a/hf-logo.svg) | `942cad1ccda905ac5a659dfd2d78b344fccfb84a8a3ac3721e08f488205638a0` | [Upstream policy](https://huggingface.co/brand) | “Download the official Hugging Face brand assets to use in your projects.” | None recorded |
| `colour/htop.svg` | htop | [Source](https://raw.githubusercontent.com/htop-dev/htop/03d5e4746f53bd07daf68638d714a7fec336297b/htop.svg) | `91bd25b2d2717993f6989e49bbedcadd0c9583f9b5b58a28f6d2d5e5c5e28703` | None recorded | No artwork licence recorded. | None recorded |
| `colour/hx.svg` | Helix | [Source](https://raw.githubusercontent.com/helix-editor/helix/ffcec2edeb996a0169ca50e5d3e707cf1a1fb4b4/logo.svg) | `88e1cc4119b9fff7cb4b5d7e926a72360731eab365c8d4e2b5e1efd74966f0dd` | [Upstream policy](https://github.com/helix-editor/helix/discussions/10958#discussioncomment-9775804) | “It is licensed under the MPL 2.0 license” | Helix logo by Jake Langford (@jakenvac); MPL 2.0. Preserve notices, include the licence, and make the covered artwork source available. |
| `colour/kubectl.svg` | Kubernetes | [Source](https://raw.githubusercontent.com/cncf/artwork/c2e619cdf85e8bac090ceca7c0834c5cfedf9426/projects/kubernetes/icon/color/kubernetes-icon-color.svg) | `ff5427cfeeff39e82834ab1b4fe3ed61fc08596225a17eed56adc04f7cc1f712` | [Upstream policy](https://www.linuxfoundation.org/legal/trademark-usage) | “The link and all other usage of a logo of The Linux Foundation shall be done using the official versions of The Linux Foundation logos obtained from The Linux Foundation or its projects. Do not use logos or names of The Linux Foundation in any commercial or marketing context other than as expressly permitted in this policy unless you have obtained explicit written permission from The Linux Foundation to do so.” | Kubernetes is a registered trademark of The Linux Foundation. |
| `colour/mpv.svg` | mpv | [Source](https://raw.githubusercontent.com/mpv-player/mpv/da400ed3a9b54408d1b5112855a7281380a1ef52/etc/mpv-gradient.svg) | `bf6082c81dcc8b8c6351326b53530f461258af9ca71c4642372654eba29c598f` | [Upstream policy](https://raw.githubusercontent.com/mpv-player/mpv/da400ed3a9b54408d1b5112855a7281380a1ef52/Copyright) | “mpv as a whole is licensed under the GNU General Public License GPL version 2 or later (called GPLv2+ in this document, see LICENSE.GPL for full license text) by default, or the GNU Lesser General Public License LGPL version 2 or later (LGPLv2.1+ in this document, see LICENSE.LGPL for full license text) if built with the -Dgpl=false configure switch.” No artwork licence recorded. | None recorded |
| `colour/nvim.svg` | Neovim | [Source](https://raw.githubusercontent.com/neovim/neovim.github.io/37046d568c722d4115d6ba5fed081c83bbd096ac/static/logos/neovim-mark.svg) | `4d63e1b4de99e936dd8b3c94d5a6ce2b1e7892790030e4e2f47f8ccf9d56d27a` | [Upstream policy](https://neovim.io/) | “Neovim logo by Jason Long, CC BY 3.0.” | Neovim logo by Jason Long, https://neovim.io/, CC BY 3.0 (https://creativecommons.org/licenses/by/3.0/). |
| `colour/perl.svg` | Perl | [Source](https://raw.githubusercontent.com/metacpan/perl-assets/d942561f594feab70c7a8905d70d675c4bdd4d31/blessed/exports/perl-081-64.svg) | `22fc547bac7683a3a24a46ef5a870d97bbeeeebfd4f2bbe06f4f40b54fd333c1` | [Upstream policy](https://raw.githubusercontent.com/metacpan/perl-assets/d942561f594feab70c7a8905d70d675c4bdd4d31/README.md) | “This logo is hereby released under CC-BY.” | The Perl Logo, Copyright (c) 2024 Olaf Alders. Original camel by Zach Roszczewski, commissioned by Neil Bowers; blessed artwork by Sébastien Feugère. CC BY 4.0 (https://creativecommons.org/licenses/by/4.0/). https://perl.org. Unmodified. |
| `colour/php.svg` | PHP | [Source](https://raw.githubusercontent.com/php/web-php/b24d3106d45cc39e34ae0055386a1ae387019a20/public/images/logos/new-php-logo.svg) | `2132ce6951ad588f001d6e17d7b8d6389de2f64d659c5eeb2615551ade79a9aa` | [Upstream policy](https://www.php.net/download-logos.php) | “The author Colin Viebrock released the PHP logo as Creative Commons Attribution-Share Alike 4.0 International, feel free to reuse, do not forget the terms of use:” | PHP logo by Colin Viebrock, CC BY-SA 4.0 (https://creativecommons.org/licenses/by-sa/4.0/). Unmodified. No endorsement is implied. |
| `colour/pi.svg` | Pi | [Source](https://raw.githubusercontent.com/earendil-works/pi/902cd683f234766a8c5e47266b5036de06d4898b/apps/p4-mac/App/AppIcon.icon/Assets/pi-logo-on-light.svg) | `6d88e263d766447efcdb9b21ed64725310f72e79dca009b49859e2c7a0161de1` | [Upstream policy](https://raw.githubusercontent.com/earendil-works/pi/902cd683f234766a8c5e47266b5036de06d4898b/LICENSE) | “Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:” | Copyright (c) 2026 Earendil Inc. Include the MIT copyright and permission notice for the pinned repository SVG. |
| `colour/poetry.svg` | Poetry | [Source](https://raw.githubusercontent.com/python-poetry/website/386140f845b22a6b8f481a5395be4089c09bb14a/static/images/logo-origami.svg) | `2026941fe675c44d5678fb0bff68c4b448bcc4909fba8a924dea71781e2b6408` | None recorded | No artwork licence recorded. | None recorded |
| `colour/pre-commit.svg` | pre-commit | [Source](https://raw.githubusercontent.com/pre-commit/pre-commit.com/544b788370fa5a4f4f491c4e6636000236554cd1/logo.svg) | `a5f9a693f88bfb5125668bae14fe834b6f5dcaa9bf1d08f8d7be1483d93bf635` | None recorded | No artwork licence recorded. | None recorded |
| `colour/prettier.svg` | Prettier | [Source](https://raw.githubusercontent.com/prettier/prettier-logo/06997b307e0608ebee2044dafa0b9429d6b5a103/images/prettier-icon-clean-centred.svg) | `f3b954ed2c8badf6d7342f9e4e412dc0b7c4157b5f8fc83d71d99a750ac1775c` | [Upstream policy](https://raw.githubusercontent.com/prettier/prettier-logo/06997b307e0608ebee2044dafa0b9429d6b5a103/LICENSE) | “Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:” | Copyright 2017 James Long. Include the complete MIT licence from the artwork repository. |
| `colour/prometheus.svg` | Prometheus | [Source](https://raw.githubusercontent.com/cncf/artwork/c2e619cdf85e8bac090ceca7c0834c5cfedf9426/projects/prometheus/icon/color/prometheus-icon-color.svg) | `a96d48cc7f1c91de940dacbf30581850fd2c0ed4afaf1b0b94fb86eb1d0aef6e` | [Upstream policy](https://www.linuxfoundation.org/legal/trademark-usage) | “A logo should not be displayed with color variations, or with other elements superimposed on top of the logo.” | Prometheus is a registered trademark of The Linux Foundation. No endorsement is implied. |
| `colour/qwen-code.svg` | Qwen Code | [Source](https://raw.githubusercontent.com/QwenLM/qwen-code/bba1d089b7be813184ec0c8f7249762b185183c1/packages/desktop/bootstrap/qwen-code-logo.svg) | `24156c849c9124505e13b38c6583a9d5d85a1f57d996c324d967f480a4d88696` | [Upstream policy](https://raw.githubusercontent.com/QwenLM/qwen-code/bba1d089b7be813184ec0c8f7249762b185183c1/LICENSE) | “This License does not grant permission to use the trade names, trademarks, service marks, or product names of the Licensor, except as required for reasonable and customary use in describing the origin of the Work and reproducing the content of the NOTICE file.” | Retain Apache-2.0 and relevant notices, including Copyright 2026 Qwen Team from the desktop NOTICE; retain applicable copyright notices in the root licence. |
| `colour/rclone.svg` | Rclone | [Source](https://raw.githubusercontent.com/rclone/rclone/9e3390b7c5cb0a16d0a2a89ae6c1cd4fb1120569/graphics/logo/svg/logo_symbol_color.svg) | `bfc8f1b25ada3a31cf3c25eb818d46c11c78717c0ca0d3d42c00f25af69b3eb5` | [Upstream policy](https://raw.githubusercontent.com/rclone/rclone/9e3390b7c5cb0a16d0a2a89ae6c1cd4fb1120569/graphics/logo/README.md) | “The logo was designed by Andreas Chlupka” No artwork licence recorded. | Logo designed by Andreas Chlupka (credit; no attribution requirement found). |
| `colour/ruby.svg` | Ruby | [Source](https://raw.githubusercontent.com/ruby/www.ruby-lang.org/b94f9f57fc88ca523a2de9cdf33a4fe8914b3da7/images/header-ruby-logo.svg) | `128ab0befae77abb5b74f6082b9b9185a0d99558d04c98b1e56de1fa65c28ce6` | [Upstream policy](https://www.ruby-lang.org/en/about/logo/) | “The Ruby logo is Copyright © 2006, Yukihiro Matsumoto. It is licensed under the terms of the Creative Commons Attribution-ShareAlike 2.5 License agreement.” | Ruby logo, Copyright © 2006 Yukihiro Matsumoto, CC BY-SA 2.5 (https://creativecommons.org/licenses/by-sa/2.5/). Unmodified. |
| `colour/ruff.svg` | Ruff | [Source](https://web.archive.org/web/20261206203427id_/https://astral.sh/static/SVG/ruff.svg) | `532673cb8e47499aa06c6eee2ddb5c6212e26cf31afcea6d93443af34371edd3` | [Upstream policy](https://astral.sh/ruff) | No artwork licence recorded. | None recorded |
| `colour/starship.svg` | Starship | [Source](https://raw.githubusercontent.com/starship/starship/f60930caab1ddd0bce316151edc8cbe59ec0868b/media/icon.svg) | `5d6a0c4b91ce00cd54c6e58d613e67fb926375fcaf46a739c7788ed6adea8bc9` | None recorded | No artwork licence recorded. | None recorded |
| `colour/syncthing.svg` | Syncthing | [Source](https://raw.githubusercontent.com/syncthing/syncthing/bdfd0f0548d2f6fc4b5500690dbd383baa3b0561/assets/logo-only.svg) | `32a59ba5e16eea315c533d38358107984049d54c8130122cd0a63480fffa80dd` | [Upstream policy](https://github.com/syncthing/syncthing/issues/8347#issuecomment-1127996095) | “If you want the simplest and most reasonable variant, take the current files and consider them MPLv2, copyright The Syncthing Authors (of which gillisig is one).” | Copyright The Syncthing Authors; MPL 2.0. Preserve the notice, include the licence, and make the covered artwork source available. |
| `colour/task.svg` | Task | [Source](https://raw.githubusercontent.com/go-task/task/ca3c0cd16a760b2832ef53d2ccaa81e22c4cea44/website/src/public/img/logo.svg) | `31bbfbd9df5d3c426b567ee3fc71f3a345dd8d6716a3220cdc5a18447acb3008` | [Upstream policy](https://raw.githubusercontent.com/go-task/task/ca3c0cd16a760b2832ef53d2ccaa81e22c4cea44/LICENSE) | “Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:” | Copyright (c) 2016 Andrey Nering. Include the MIT copyright and permission notice. |
| `colour/tilt.svg` | Tilt | [Source](https://raw.githubusercontent.com/tilt-dev/tilt/798252a38d51f1d832854b8e082118ef184feb3f/web/src/assets/svg/logo.svg) | `9c731cbd4dba77fbe9de69261a12ec226d261e94c09d1b315a1e34aad8b7adae` | [Upstream policy](https://raw.githubusercontent.com/tilt-dev/tilt/798252a38d51f1d832854b8e082118ef184feb3f/LICENSE) | “This License does not grant permission to use the trade names, trademarks, service marks, or product names of the Licensor, except as required for reasonable and customary use in describing the origin of the Work and reproducing the content of the NOTICE file.” | Tilt, Copyright 2022 Docker, Inc. Retain the upstream Apache-2.0 LICENSE and NOTICE with redistribution. |
| `colour/uv.svg` | uv | [Source](https://raw.githubusercontent.com/astral-sh/docs/6ec88a0165249c42bc5b27b377df80884f2c62ca/site/uv/assets/logo-letter.svg) | `fc5aeabf925cbdaba99f4e86635eeef2d47a5ecd715d7994490ef9082fd12bfb` | [Upstream policy](https://github.com/astral-sh/docs#license) | “Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in uv by you, as defined in the Apache-2.0 license, shall be dually licensed as above, without any additional terms or conditions.” No artwork licence recorded. | None recorded |
| `colour/yarn.svg` | Yarn | [Source](https://raw.githubusercontent.com/yarnpkg/assets/76d30ca2aebed5b73ea8131d972218fb860bd32d/yarn-kitten-circle.svg) | `683406caba9c47fb2ea29e6ffe7fc951da41e6678e40100acb7d62073a7c64a3` | [Upstream policy](https://raw.githubusercontent.com/yarnpkg/assets/76d30ca2aebed5b73ea8131d972218fb860bd32d/README.md) | “Licensed under a Creative Commons Attribution 4.0 International (CC BY 4.0) license.” | Yarn logo, Yarn project assets, https://github.com/yarnpkg/assets/tree/76d30ca2aebed5b73ea8131d972218fb860bd32d, CC BY 4.0 (https://creativecommons.org/licenses/by/4.0/). Note any changes, if made. |
| `colour/zig.svg` | Zig | [Source](https://raw.githubusercontent.com/ziglang/logo/6446ba8e37a0651da720d8869e1ce9264fa0c0b9/zig-mark.svg) | `c76f258549bdb645552a745ad70e3809b45c4285a5e085334ff5ed4196b2995d` | [Upstream policy](https://raw.githubusercontent.com/ziglang/logo/6446ba8e37a0651da720d8869e1ce9264fa0c0b9/README.md) | “Licensed under the Attribution-ShareAlike 4.0 International (CC BY-SA 4.0).” | Zig Project logo, CC BY-SA 4.0 (https://creativecommons.org/licenses/by-sa/4.0/), sourced from https://github.com/ziglang/logo/tree/6446ba8e37a0651da720d8869e1ce9264fa0c0b9. Indicate modifications if any; license adaptations under CC BY-SA 4.0. |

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
