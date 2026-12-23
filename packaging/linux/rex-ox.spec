Name:           rex-ox
Version:        %{version}
Release:        1
Summary:        Desktop and terminal clients for the Rex multiplexer
# Documented terms for the payload; see docs/package-notices.md for blockers.
License:        0BSD AND Apache-2.0 AND Bitstream-Vera AND BSD-2-Clause AND BSD-3-Clause AND CC-BY-3.0 AND CC-BY-4.0 AND CC-BY-NC-SA-4.0 AND CC-BY-SA-2.5 AND CC-BY-SA-4.0 AND CC0-1.0 AND CDLA-Permissive-2.0 AND FSL-1.1-MIT AND ISC AND MIT AND MIT-Modern-Variant AND MIT-open-group AND MPL-2.0 AND OFL-1.1-no-RFN AND OFL-1.1-RFN AND Unicode-3.0 AND Unlicense AND Zlib
URL:            https://github.com/zzwong/rex-ox
# The wrapper supplies the locally qualified tarball.
Source0:        rex-ox-%{version}-linux-%{_arch}.tar.gz
Source1:        io.github.zzwong.RexOx.metainfo.xml
ExclusiveArch:  x86_64 aarch64
BuildRequires:  appstream
BuildRequires:  desktop-file-utils
Requires:       dejavu-sans-fonts
Requires:       dejavu-sans-mono-fonts
Requires:       fontconfig
Requires:       hicolor-icon-theme
Requires:       openssh-clients
Requires:       xdg-utils
# The ELF dependency generator cannot see runtime-loaded libraries or drivers.
Requires:       libEGL.so.1()(64bit)
Requires:       libvulkan.so.1()(64bit)
Requires:       libwayland-client.so.0()(64bit)
Requires:       libwayland-egl.so.1()(64bit)
Requires:       libX11-xcb.so.1()(64bit)
Requires:       libXcursor.so.1()(64bit)
Requires:       libXi.so.6()(64bit)
Requires:       mesa-libEGL%{?_isa}
Requires:       mesa-vulkan-drivers%{?_isa}
Obsoletes:      rex-linux < %{version}-%{release}
Provides:       rex-linux = %{version}-%{release}

# Pack the release ELF bytes verbatim, but still generate dependencies.
%global debug_package %{nil}
%global __os_install_post %{nil}

%description
rex-gui shows a Rex server's sessions, tabs and panes in a window.
rex-tui attaches to a Rex session from a terminal.

%prep
%setup -q -n rex-ox-%{version}-linux-%{_arch}

%install
mkdir -p "%{buildroot}/usr"
cp -a bin share "%{buildroot}/usr/"
install -Dm644 "%{SOURCE1}" "%{buildroot}%{_metainfodir}/io.github.zzwong.RexOx.metainfo.xml"

%check
desktop-file-validate "%{buildroot}%{_datadir}/applications/io.github.zzwong.RexOx.desktop"
appstreamcli validate-tree --strict --no-net "%{buildroot}"

%files
/usr/bin/rex-gui
/usr/bin/rex-tui
/usr/share/applications/io.github.zzwong.RexOx.desktop
/usr/share/icons/hicolor/16x16/apps/io.github.zzwong.RexOx.png
/usr/share/icons/hicolor/24x24/apps/io.github.zzwong.RexOx.png
/usr/share/icons/hicolor/32x32/apps/io.github.zzwong.RexOx.png
/usr/share/icons/hicolor/48x48/apps/io.github.zzwong.RexOx.png
/usr/share/icons/hicolor/64x64/apps/io.github.zzwong.RexOx.png
/usr/share/icons/hicolor/128x128/apps/io.github.zzwong.RexOx.png
/usr/share/icons/hicolor/256x256/apps/io.github.zzwong.RexOx.png
/usr/share/icons/hicolor/512x512/apps/io.github.zzwong.RexOx.png
%{_metainfodir}/io.github.zzwong.RexOx.metainfo.xml
%doc /usr/share/doc/rex-ox/README.md
%doc /usr/share/doc/rex-ox/CHANGELOG.md
# Keep third-party terms even when the installation omits documentation.
%license /usr/share/doc/rex-ox/THIRD-PARTY-NOTICES.txt
%license /usr/share/licenses/rex-ox/LICENSE

%changelog
* Sun Nov 22 2026 rex-ox <noreply@localhost> - %{version}-1
- Desktop client rex-gui and terminal client rex-tui.
