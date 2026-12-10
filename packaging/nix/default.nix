{ nixpkgsPath }:
let
  pins = import ./pins.nix;
  inherit (pins.release) version;
  nixpkgs = builtins.path {
    path =
      assert builtins.substring 0 1 nixpkgsPath == "/" || throw "rex-ox: use an absolute nixpkgsPath";
      /. + nixpkgsPath;
    name = "nixpkgs-${pins.nixpkgs.rev}";
    sha256 = pins.nixpkgs.narHash;
  };
  pkgs = import nixpkgs {
    localSystem.system = pins.system;
    config = { };
    overlays = [ ];
  };
  inherit (pkgs) lib;
  # These libraries can be loaded at runtime without appearing in DT_NEEDED.
  runtimeLibraries = map lib.getLib (with pkgs; [
    libglvnd
    libx11
    libxcursor
    libxi
    libxkbcommon
    vulkan-loader
    wayland
  ]);
in
pkgs.stdenv.mkDerivation {
  pname = "rex-ox";
  inherit version;
  src = pkgs.fetchurl {
    url = "https://github.com/zzwong/rex-ox/releases/download/v${version}/rex-ox-${version}-linux-${pins.arch}.tar.gz";
    inherit (pins.release) hash;
  };

  nativeBuildInputs = with pkgs; [
    autoPatchelfHook
    makeWrapper
  ];
  buildInputs = runtimeLibraries ++ (with pkgs; [
    fontconfig
    libxcb
    openssl
    stdenv.cc.cc.lib
    zstd
  ]);
  runtimeDependencies = runtimeLibraries;
  dontConfigure = true;
  dontBuild = true;
  dontPatchELF = true;
  dontStrip = true;
  strictDeps = true;

  installPhase = ''
    runHook preInstall
    mkdir -p "$out"
    cp -a bin share "$out/"
    wrapProgram "$out/bin/rex-gui" --prefix PATH : "${lib.makeBinPath (with pkgs; [
      fontconfig
      glib
      openssh
      xdg-utils
    ])}"
    wrapProgram "$out/bin/rex-tui" --prefix PATH : "${lib.makeBinPath [ pkgs.openssh ]}"
    runHook postInstall
  '';

  meta = {
    description = "Desktop and terminal clients for Rex";
    mainProgram = "rex-gui";
    platforms = [ pins.system ];
  };
}
