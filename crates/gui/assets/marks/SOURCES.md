# Program marks

rex-gui shows these marks for programs it recognises in a pane. Mask files
are named by `Program::key` in `rex_core::program`. Full-colour artwork uses
the same key under `colour/`. Lua has no mask.

Each logo is its owner's trademark. rex-gui shows it only to say which program
is running in a pane, and implies no endorsement. Every mark can be dropped or
swapped by changing this directory and `crates/gui/src/marks.rs`.

## Files

Each mask is one `<svg viewBox="0 0 24 24">` holding only black `<path>`
elements (GPUI draws the SVG as a one-colour mask). Conversion removes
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
