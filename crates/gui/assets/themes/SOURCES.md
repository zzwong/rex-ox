# Terminal themes

rex-gui embeds these 28 Ghostty theme files and lists them with Kiln and
Paper. The files keep the names Ghostty uses. A theme file of the same name
in a Ghostty theme folder or in `rex-gui/themes` replaces one.
`crates/gui/src/themes/bundled.rs` embeds them.

## Files

Each file is an unchanged copy of the file of the same name in the `ghostty/`
folder of [iTerm2-Color-Schemes][itcs] at commit
`86a776d947b6f0c95d35005cb67f3cea435362fc`. That commit is the source of
Ghostty 1.4.0's theme pack (`ghostty-themes-release-20261019-151001-86a776d`),
so every file matches the copy Ghostty 1.4.0 installs in
`/usr/share/ghostty/themes`, byte for byte. The collection's MIT licence
covers the conversion and says that each theme's copyright and licence belong
to its author.

Each theme was chosen because the collection's `licenses.yml`, at commit
`fc1d21af4bdca222fcff1ec7f0e65c97094edd4e`, records MIT or Apache-2.0 for
it. The table records the licence and copyright line found in the theme's
upstream repository at the pinned commit, which the [Notices](#notices)
reproduce. The Source column links the copied file; the Theme column links
the upstream licence.

| File | SHA-256 | Source | Theme | Licence | Copyright |
| --- | --- | --- | --- | --- | --- |
| `Catppuccin Latte` | `de3e61fce3876b3513ef996743427d7ff16e7b7a217456d1568b0b0b1bcd1bdd` | [ghostty/Catppuccin Latte](https://github.com/mbadolato/iTerm2-Color-Schemes/blob/86a776d947b6f0c95d35005cb67f3cea435362fc/ghostty/Catppuccin%20Latte) | [catppuccin/palette@07d02aa110ef](https://github.com/catppuccin/palette/blob/07d02aa110ef9eb7e7427afca5c73ba9cf7f8ebd/LICENSE) | MIT | Copyright (c) 2021 Catppuccin |
| `Catppuccin Frappe` | `3b567f6d026b02d410deae7f4ac13b306fa79addabae01be495294d305a6a7cf` | [ghostty/Catppuccin Frappe](https://github.com/mbadolato/iTerm2-Color-Schemes/blob/86a776d947b6f0c95d35005cb67f3cea435362fc/ghostty/Catppuccin%20Frappe) | [catppuccin/palette@07d02aa110ef](https://github.com/catppuccin/palette/blob/07d02aa110ef9eb7e7427afca5c73ba9cf7f8ebd/LICENSE) | MIT | Copyright (c) 2021 Catppuccin |
| `Catppuccin Macchiato` | `7f4b46ee776a3b346edf75c989ac94518ed8d39d4a7193585c5dfcd972e943f3` | [ghostty/Catppuccin Macchiato](https://github.com/mbadolato/iTerm2-Color-Schemes/blob/86a776d947b6f0c95d35005cb67f3cea435362fc/ghostty/Catppuccin%20Macchiato) | [catppuccin/palette@07d02aa110ef](https://github.com/catppuccin/palette/blob/07d02aa110ef9eb7e7427afca5c73ba9cf7f8ebd/LICENSE) | MIT | Copyright (c) 2021 Catppuccin |
| `Catppuccin Mocha` | `9a84ba97147259c7870415c021774c28db9af639c97f9d9045862b81734792ca` | [ghostty/Catppuccin Mocha](https://github.com/mbadolato/iTerm2-Color-Schemes/blob/86a776d947b6f0c95d35005cb67f3cea435362fc/ghostty/Catppuccin%20Mocha) | [catppuccin/palette@07d02aa110ef](https://github.com/catppuccin/palette/blob/07d02aa110ef9eb7e7427afca5c73ba9cf7f8ebd/LICENSE) | MIT | Copyright (c) 2021 Catppuccin |
| `GitHub Light Default` | `5c361e5a6a8e3fcbef1575946ae7ed1a1b5a8e7454b82578438cb8d2c5267287` | [ghostty/GitHub Light Default](https://github.com/mbadolato/iTerm2-Color-Schemes/blob/86a776d947b6f0c95d35005cb67f3cea435362fc/ghostty/GitHub%20Light%20Default) | [primer/github-vscode-theme@ea6333326821](https://github.com/primer/github-vscode-theme/blob/ea6333326821e05eabdce55927450c3ba75b3f55/LICENSE) | MIT | Copyright (c) 2020 Primer |
| `GitHub Dark Default` | `55da9f77b42aa38568556d2d988f095e4c0a06cf0349047ce32094b85b6ccb45` | [ghostty/GitHub Dark Default](https://github.com/mbadolato/iTerm2-Color-Schemes/blob/86a776d947b6f0c95d35005cb67f3cea435362fc/ghostty/GitHub%20Dark%20Default) | [primer/github-vscode-theme@ea6333326821](https://github.com/primer/github-vscode-theme/blob/ea6333326821e05eabdce55927450c3ba75b3f55/LICENSE) | MIT | Copyright (c) 2020 Primer |
| `GitHub Light High Contrast` | `4e310359be5067f3365a8353f279f51563dc59e8e6167699983df6b93eab575b` | [ghostty/GitHub Light High Contrast](https://github.com/mbadolato/iTerm2-Color-Schemes/blob/86a776d947b6f0c95d35005cb67f3cea435362fc/ghostty/GitHub%20Light%20High%20Contrast) | [primer/github-vscode-theme@ea6333326821](https://github.com/primer/github-vscode-theme/blob/ea6333326821e05eabdce55927450c3ba75b3f55/LICENSE) | MIT | Copyright (c) 2020 Primer |
| `GitHub Dark High Contrast` | `866fc6501695668ea2b71870091cf751a6c51637fe11dad35cdc3cf3003690b7` | [ghostty/GitHub Dark High Contrast](https://github.com/mbadolato/iTerm2-Color-Schemes/blob/86a776d947b6f0c95d35005cb67f3cea435362fc/ghostty/GitHub%20Dark%20High%20Contrast) | [primer/github-vscode-theme@ea6333326821](https://github.com/primer/github-vscode-theme/blob/ea6333326821e05eabdce55927450c3ba75b3f55/LICENSE) | MIT | Copyright (c) 2020 Primer |
| `Gruvbox Light` | `79bcb924ea79bfb563b729ee57184e729deb7648175bae97a09aedde7bfb5a80` | [ghostty/Gruvbox Light](https://github.com/mbadolato/iTerm2-Color-Schemes/blob/86a776d947b6f0c95d35005cb67f3cea435362fc/ghostty/Gruvbox%20Light) | [morhetz/gruvbox@ef8864bb42bf](https://github.com/morhetz/gruvbox/blob/ef8864bb42bf244f0295d1c5a403b27e3d139695/package.json) | MIT | None published; `package.json` names the author, Pavel Pertsev |
| `Gruvbox Dark` | `2f9ea0d3bc429e78f6cdb19cb1104f522bf187664f14922f3001ed7c0af54595` | [ghostty/Gruvbox Dark](https://github.com/mbadolato/iTerm2-Color-Schemes/blob/86a776d947b6f0c95d35005cb67f3cea435362fc/ghostty/Gruvbox%20Dark) | [morhetz/gruvbox@ef8864bb42bf](https://github.com/morhetz/gruvbox/blob/ef8864bb42bf244f0295d1c5a403b27e3d139695/package.json) | MIT | None published; `package.json` names the author, Pavel Pertsev |
| `Nord Light` | `082e23cdf82b897dd9f82865cd0646cecaa91700ab6139af60842b5abfaac8d6` | [ghostty/Nord Light](https://github.com/mbadolato/iTerm2-Color-Schemes/blob/86a776d947b6f0c95d35005cb67f3cea435362fc/ghostty/Nord%20Light) | [brorbw/nord-light-iterm2@2239d38eaa7c](https://github.com/brorbw/nord-light-iterm2/blob/2239d38eaa7c6b7d048c3896a105e2ac6c996f36/LICENSE.md), [nordtheme/iterm2@233a2462e04e](https://github.com/nordtheme/iterm2/blob/233a2462e04e07a9676386a52dad0c2ff6666d72/license) | MIT | Copyright (c) 2016-present Arctic Ice Studio; Copyright (c) 2016-present Sven Greb |
| `Nord` | `2e6664c01db6a651eb0d19123cff6f744997e3e3b7b0c2b6b8f7177138be50a4` | [ghostty/Nord](https://github.com/mbadolato/iTerm2-Color-Schemes/blob/86a776d947b6f0c95d35005cb67f3cea435362fc/ghostty/Nord) | [nordtheme/iterm2@233a2462e04e](https://github.com/nordtheme/iterm2/blob/233a2462e04e07a9676386a52dad0c2ff6666d72/license) | MIT | Copyright (c) 2016-present Sven Greb |
| `Rose Pine Dawn` | `4b9d68bc9f5ed906c0aa723b380317841bd1953d22146423689174cfe7f032bf` | [ghostty/Rose Pine Dawn](https://github.com/mbadolato/iTerm2-Color-Schemes/blob/86a776d947b6f0c95d35005cb67f3cea435362fc/ghostty/Rose%20Pine%20Dawn) | [rose-pine/build@1111ed6c610e](https://github.com/rose-pine/build/blob/1111ed6c610e13eeec99a5112aa937942f663b1d/LICENSE), [rose-pine/ghostty@0ed1d24ea1ba](https://github.com/rose-pine/ghostty/blob/0ed1d24ea1baba810dd3381eeee4648b1edb3720/LICENSE) | MIT | Copyright (c) mvllow; Copyright (c) Rosé Pine |
| `Rose Pine Moon` | `09969baac980a7e1bbaed18b681aee0cb8063579ebced9e330ccc4ae5ee04419` | [ghostty/Rose Pine Moon](https://github.com/mbadolato/iTerm2-Color-Schemes/blob/86a776d947b6f0c95d35005cb67f3cea435362fc/ghostty/Rose%20Pine%20Moon) | [rose-pine/build@1111ed6c610e](https://github.com/rose-pine/build/blob/1111ed6c610e13eeec99a5112aa937942f663b1d/LICENSE), [rose-pine/ghostty@0ed1d24ea1ba](https://github.com/rose-pine/ghostty/blob/0ed1d24ea1baba810dd3381eeee4648b1edb3720/LICENSE) | MIT | Copyright (c) mvllow; Copyright (c) Rosé Pine |
| `Rose Pine` | `23075d6407b3e9f0dd2a7f9d67555deedc2e31805ddde34a03d6a66725f86197` | [ghostty/Rose Pine](https://github.com/mbadolato/iTerm2-Color-Schemes/blob/86a776d947b6f0c95d35005cb67f3cea435362fc/ghostty/Rose%20Pine) | [rose-pine/build@1111ed6c610e](https://github.com/rose-pine/build/blob/1111ed6c610e13eeec99a5112aa937942f663b1d/LICENSE), [rose-pine/ghostty@0ed1d24ea1ba](https://github.com/rose-pine/ghostty/blob/0ed1d24ea1baba810dd3381eeee4648b1edb3720/LICENSE) | MIT | Copyright (c) mvllow; Copyright (c) Rosé Pine |
| `TokyoNight Day` | `a465cdf1ebf134ad7ecb48a5ef2e49c45c0d5494409ddd14154827b59a9d77f3` | [ghostty/TokyoNight Day](https://github.com/mbadolato/iTerm2-Color-Schemes/blob/86a776d947b6f0c95d35005cb67f3cea435362fc/ghostty/TokyoNight%20Day) | [folke/tokyonight.nvim@d8e9ca64c0b8](https://github.com/folke/tokyonight.nvim/blob/d8e9ca64c0b8e574051f14bf1486ecd12b81de89/LICENSE) | Apache-2.0 | None published |
| `TokyoNight Storm` | `c8f821ae6fe880c9dcf8f400f20d29b51b9a4220748284ba2ebf7f7c739d4a40` | [ghostty/TokyoNight Storm](https://github.com/mbadolato/iTerm2-Color-Schemes/blob/86a776d947b6f0c95d35005cb67f3cea435362fc/ghostty/TokyoNight%20Storm) | [folke/tokyonight.nvim@d8e9ca64c0b8](https://github.com/folke/tokyonight.nvim/blob/d8e9ca64c0b8e574051f14bf1486ecd12b81de89/LICENSE) | Apache-2.0 | None published |
| `TokyoNight Night` | `b4890703f0b1839416eb394094f302f00938b2e7aa4bcb868be1116e4d2378b6` | [ghostty/TokyoNight Night](https://github.com/mbadolato/iTerm2-Color-Schemes/blob/86a776d947b6f0c95d35005cb67f3cea435362fc/ghostty/TokyoNight%20Night) | [folke/tokyonight.nvim@d8e9ca64c0b8](https://github.com/folke/tokyonight.nvim/blob/d8e9ca64c0b8e574051f14bf1486ecd12b81de89/LICENSE) | Apache-2.0 | None published |
| `One Half Light` | `40e330a892c8f27b18c52fbcf7872358169eed21535044b72c22471201687257` | [ghostty/One Half Light](https://github.com/mbadolato/iTerm2-Color-Schemes/blob/86a776d947b6f0c95d35005cb67f3cea435362fc/ghostty/One%20Half%20Light) | [sonph/onehalf@75eb2e97acd7](https://github.com/sonph/onehalf/blob/75eb2e97acd74660779fed8380989ee7891eec56/LICENSE.txt) | MIT | Copyright (c) 2019 Son A. Pham |
| `One Half Dark` | `e2296672f089d8476186b234bc8c46f4810d397df02951f0259eea241476db93` | [ghostty/One Half Dark](https://github.com/mbadolato/iTerm2-Color-Schemes/blob/86a776d947b6f0c95d35005cb67f3cea435362fc/ghostty/One%20Half%20Dark) | [sonph/onehalf@75eb2e97acd7](https://github.com/sonph/onehalf/blob/75eb2e97acd74660779fed8380989ee7891eec56/LICENSE.txt) | MIT | Copyright (c) 2019 Son A. Pham |
| `Everforest Light Med` | `fbb0758322e3e2bf6f1e967a268d89c562b18efc61216624927f81a83e6625a2` | [ghostty/Everforest Light Med](https://github.com/mbadolato/iTerm2-Color-Schemes/blob/86a776d947b6f0c95d35005cb67f3cea435362fc/ghostty/Everforest%20Light%20Med) | [icewind/everforest.iterm2@95dd64db6a69](https://github.com/icewind/everforest.iterm2/blob/95dd64db6a69dbabd9b5b8286ef18587d53874c2/LICENSE), [sainnhe/everforest@85a86eb62409](https://github.com/sainnhe/everforest/blob/85a86eb62409e3ec88713bff3d1b9d7374e112e4/LICENSE) | MIT | Copyright (c) 2021 Nikolai Osaulenko; Copyright (c) 2019 sainnhe |
| `Everforest Dark Hard` | `d21fd3710cb3277231e7dd820938fd4c9a66f75bdc52d41ceff1a163e6c65fc4` | [ghostty/Everforest Dark Hard](https://github.com/mbadolato/iTerm2-Color-Schemes/blob/86a776d947b6f0c95d35005cb67f3cea435362fc/ghostty/Everforest%20Dark%20Hard) | [icewind/everforest.iterm2@95dd64db6a69](https://github.com/icewind/everforest.iterm2/blob/95dd64db6a69dbabd9b5b8286ef18587d53874c2/LICENSE), [sainnhe/everforest@85a86eb62409](https://github.com/sainnhe/everforest/blob/85a86eb62409e3ec88713bff3d1b9d7374e112e4/LICENSE) | MIT | Copyright (c) 2021 Nikolai Osaulenko; Copyright (c) 2019 sainnhe |
| `Kanagawa Wave` | `eca86ffb7a43cce33c74fdbeab8514d57f2cd1dbaef87ff727a72f8883e88305` | [ghostty/Kanagawa Wave](https://github.com/mbadolato/iTerm2-Color-Schemes/blob/86a776d947b6f0c95d35005cb67f3cea435362fc/ghostty/Kanagawa%20Wave) | [rebelot/kanagawa.nvim@bb85e4bfc8d8](https://github.com/rebelot/kanagawa.nvim/blob/bb85e4bfc8d89b0e62c8fa53ccdd13d12e2f77b3/LICENSE) | MIT | Copyright (c) 2021 Tommaso Laurenzi |
| `Kanagawa Dragon` | `917b0296454c5e800f3cbdcb2feb245e720878418753daba7bd62346130ab1b5` | [ghostty/Kanagawa Dragon](https://github.com/mbadolato/iTerm2-Color-Schemes/blob/86a776d947b6f0c95d35005cb67f3cea435362fc/ghostty/Kanagawa%20Dragon) | [rebelot/kanagawa.nvim@bb85e4bfc8d8](https://github.com/rebelot/kanagawa.nvim/blob/bb85e4bfc8d89b0e62c8fa53ccdd13d12e2f77b3/LICENSE) | MIT | Copyright (c) 2021 Tommaso Laurenzi |
| `Tomorrow` | `a03cfa084054a9bfac55a8d819ea9fb28d9aea57d566077afefe34f0f38c67ca` | [ghostty/Tomorrow](https://github.com/mbadolato/iTerm2-Color-Schemes/blob/86a776d947b6f0c95d35005cb67f3cea435362fc/ghostty/Tomorrow) | [chriskempson/tomorrow-theme@ccf6666d8881](https://github.com/chriskempson/tomorrow-theme/blob/ccf6666d888198d341b26b3a99d0bc96500ad503/LICENSE.md) | MIT | Copyright (C) 2011 Chris Kempson |
| `Tomorrow Night` | `7bd24b6b394b734419cc5d975997e91c2e79538e7671737c45f2a1b02dc4791b` | [ghostty/Tomorrow Night](https://github.com/mbadolato/iTerm2-Color-Schemes/blob/86a776d947b6f0c95d35005cb67f3cea435362fc/ghostty/Tomorrow%20Night) | [chriskempson/tomorrow-theme@ccf6666d8881](https://github.com/chriskempson/tomorrow-theme/blob/ccf6666d888198d341b26b3a99d0bc96500ad503/LICENSE.md) | MIT | Copyright (C) 2011 Chris Kempson |
| `Selenized Light` | `bacd8641a7b0bfc99a4e63138f10cc0e6714a020ed43de22bb582565989394de` | [ghostty/Selenized Light](https://github.com/mbadolato/iTerm2-Color-Schemes/blob/86a776d947b6f0c95d35005cb67f3cea435362fc/ghostty/Selenized%20Light) | [jan-warchol/selenized@9a753d5c575c](https://github.com/jan-warchol/selenized/blob/9a753d5c575c48e29eeb2be745d9571b4cec42b3/LICENSE.txt) | MIT | Copyright (c) 2021 Jan Warchoł |
| `Selenized Dark` | `fee3774e8c192dd4f5982268d6c31c5ebfc6553f74cf3903556cda0f7292978f` | [ghostty/Selenized Dark](https://github.com/mbadolato/iTerm2-Color-Schemes/blob/86a776d947b6f0c95d35005cb67f3cea435362fc/ghostty/Selenized%20Dark) | [jan-warchol/selenized@9a753d5c575c](https://github.com/jan-warchol/selenized/blob/9a753d5c575c48e29eeb2be745d9571b4cec42b3/LICENSE.txt) | MIT | Copyright (c) 2021 Jan Warchoł |

[itcs]: https://github.com/mbadolato/iTerm2-Color-Schemes/tree/86a776d947b6f0c95d35005cb67f3cea435362fc

Notes on the sources:

- Gruvbox: `morhetz/gruvbox` has no licence file. Its `package.json` at the
  pinned commit declares `"license": "MIT"` and names Pavel Pertsev as the
  author. The notice below is the MIT permission text with no copyright line.
- Tokyo Night: `folke/tokyonight.nvim` ships the Apache-2.0 text, no `NOTICE`
  file and no copyright line at the pinned commit.
- Nord Light: the collection credits `brorbw/nord-light-iterm2` for this
  file, and its `licenses.yml` records `nordtheme/iterm2`. Both are MIT; the
  notices carry both.
- Rosé Pine: `licenses.yml` records `rose-pine/build` and notes that
  `rose-pine/ghostty` endorses the collection's files. Both are MIT; the
  notices carry both.
- Everforest: the collection ports these files from
  `icewind/everforest.iterm2`, which is built on `sainnhe/everforest`. Both
  are MIT; the notices carry both.
- Kanagawa Lotus is left out: `licenses.yml` records no licence for it.

## Notices

### iTerm2-Color-Schemes

`LICENSE` at commit `86a776d947b6f0c95d35005cb67f3cea435362fc`. Covers the
collection's conversion of every file.

```
MIT License

Copyright (c) 2011 to Present Mark Badolato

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

This license covers the iTerm-Color-Schemes repository collection of themes. 

The copyright/license for each individual theme belongs to the author of that theme.
```

### Catppuccin

`LICENSE` from `catppuccin/palette` at commit
`07d02aa110ef9eb7e7427afca5c73ba9cf7f8ebd`. Applies to Catppuccin Latte,
Frappe, Macchiato and Mocha.

```
MIT License

Copyright (c) 2021 Catppuccin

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

### GitHub

`LICENSE` from `primer/github-vscode-theme` at commit
`ea6333326821e05eabdce55927450c3ba75b3f55`. Applies to GitHub Light Default,
Dark Default, Light High Contrast and Dark High Contrast.

```
MIT License

Copyright (c) 2020 Primer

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

### Nord

`license` from `nordtheme/iterm2` at commit
`233a2462e04e07a9676386a52dad0c2ff6666d72`. Applies to Nord.

```
MIT License (MIT)

Copyright (c) 2016-present Sven Greb <development@svengreb.de> (https://www.svengreb.de)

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

### Nord Light

`LICENSE.md` from `brorbw/nord-light-iterm2` at commit
`2239d38eaa7c6b7d048c3896a105e2ac6c996f36`. Applies to Nord Light.

```
MIT License (MIT)

Copyright (c) 2016-present Arctic Ice Studio development@arcticicestudio.com (http://arcticicestudio.com) Copyright (c) 2016-present Sven Greb code@svengreb.de (http://svengreb.de)

Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
```

### Rosé Pine (`rose-pine/build`)

`LICENSE` from `rose-pine/build` at commit
`1111ed6c610e13eeec99a5112aa937942f663b1d`. Applies to Rose Pine Dawn, Rose
Pine Moon and Rose Pine.

```
MIT License

Copyright (c) mvllow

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

### Rosé Pine (`rose-pine/ghostty`)

`LICENSE` from `rose-pine/ghostty` at commit
`0ed1d24ea1baba810dd3381eeee4648b1edb3720`. Applies to Rose Pine Dawn, Rose
Pine Moon and Rose Pine.

```
MIT License

Copyright (c) Rosé Pine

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

### One Half

`LICENSE.txt` from `sonph/onehalf` at commit
`75eb2e97acd74660779fed8380989ee7891eec56`. Applies to One Half Light and
One Half Dark.

```
MIT License

Copyright (c) 2019 Son A. Pham <sp@sonpham.me>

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

### Everforest (`icewind/everforest.iterm2`)

`LICENSE` from `icewind/everforest.iterm2` at commit
`95dd64db6a69dbabd9b5b8286ef18587d53874c2`. Applies to Everforest Light Med
and Everforest Dark Hard.

```
MIT License

Copyright (c) 2021 Nikolai Osaulenko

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

### Everforest (`sainnhe/everforest`)

`LICENSE` from `sainnhe/everforest` at commit
`85a86eb62409e3ec88713bff3d1b9d7374e112e4`. Applies to Everforest Light Med
and Everforest Dark Hard.

```
MIT License

Copyright (c) 2019 sainnhe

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

### Kanagawa

`LICENSE` from `rebelot/kanagawa.nvim` at commit
`bb85e4bfc8d89b0e62c8fa53ccdd13d12e2f77b3`. Applies to Kanagawa Wave and
Kanagawa Dragon.

```
MIT License

Copyright (c) 2021 Tommaso Laurenzi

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

### Tomorrow

`LICENSE.md` from `chriskempson/tomorrow-theme` at commit
`ccf6666d888198d341b26b3a99d0bc96500ad503`. Applies to Tomorrow and Tomorrow
Night.

```
LICENSE

Tomorrow Theme is released under the MIT License:

Copyright (C) 2011 [Chris Kempson](https://github.com/chriskempson)

Permission is hereby granted, free of charge, to any person obtaining
a copy of this software and associated documentation files (the
"Software"), to deal in the Software without restriction, including
without limitation the rights to use, copy, modify, merge, publish,
distribute, sublicense, and/or sell copies of the Software, and to
permit persons to whom the Software is furnished to do so, subject to
the following conditions:

The above copyright notice and this permission notice shall be
included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND,
EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE
LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION
OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION
WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
```

### Selenized

`LICENSE.txt` from `jan-warchol/selenized` at commit
`9a753d5c575c48e29eeb2be745d9571b4cec42b3`. Applies to Selenized Light and
Selenized Dark.

```
MIT License

Copyright (c) 2021 Jan Warchoł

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

### Gruvbox

`morhetz/gruvbox` at commit `ef8864bb42bf244f0295d1c5a403b27e3d139695`
declares MIT in `package.json` and publishes no licence text or copyright
line. Applies to Gruvbox Light and Gruvbox Dark.

```
MIT License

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

### Tokyo Night

`LICENSE` from `folke/tokyonight.nvim` at commit
`d8e9ca64c0b8e574051f14bf1486ecd12b81de89`, which has no `NOTICE` file.
Applies to TokyoNight Day, TokyoNight Storm and TokyoNight Night.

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
