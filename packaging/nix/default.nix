{
  nixpkgsPath,
  releasePins,
  archive,
  manifest,
  signature,
  allowedSigners,
}:
let
  pins = import ./pins.nix;
  localPath =
    path:
    if builtins.substring 0 1 path == "/" then
      /. + path
    else
      throw "rex-ox: use absolute paths for local inputs";
  release = builtins.fromJSON (builtins.readFile (localPath releasePins));
  inherit (release) version;
  archiveName = "rex-ox-${version}-linux-${pins.arch}.tar.gz";
  nixpkgs = builtins.path {
    path = localPath nixpkgsPath;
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
  # Keep the OpenSSH signer list independent of the release assets. A change
  # of trust policy needs offline qualification of the pinned archive and
  # the private build copy before staging.
  verifier = {
    manifest = localPath manifest;
    signature = localPath signature;
    allowedSigners = localPath allowedSigners;
    verify = ../../scripts/release_verify.py;
    schema = ../../scripts/release_manifest.py;
    payload = ../../scripts/release_payload.py;
  };
in
assert lib.assertMsg (
  release.arch == pins.arch
  && builtins.match "(0|[1-9][0-9]*)[.](0|[1-9][0-9]*)[.](0|[1-9][0-9]*)" version != null
  && builtins.match "[a-f0-9]{64}" release.sha256 != null
) "rex-ox: release pins must specify x86_64, a numeric version and a lowercase SHA-256";
assert lib.assertMsg (builtins.pathExists (localPath archive)) "rex-ox: local archive is missing";
assert lib.assertMsg (
  builtins.baseNameOf archive == archiveName
  && builtins.hashFile "sha256" (localPath archive) == release.sha256
) "rex-ox: local archive name or SHA-256 does not match the release pins";
pkgs.stdenv.mkDerivation {
  pname = "rex-ox";
  inherit version;
  src = builtins.path {
    path = localPath archive;
    name = archiveName;
    recursive = false;
    sha256 = release.sha256;
  };

  nativeBuildInputs = with pkgs; [
    autoPatchelfHook
    makeWrapper
    openssh
    python3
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

  unpackPhase = ''
    runHook preUnpack
    cp "$src" '${archiveName}'
    mkdir verifier
    cp "${verifier.verify}" verifier/release_verify.py
    cp "${verifier.schema}" verifier/release_manifest.py
    cp "${verifier.payload}" verifier/release_payload.py
    # The sandbox's private build directory replaces the host's sticky /var/tmp.
    substituteInPlace verifier/release_verify.py \
      --replace-fail 'SNAPSHOT_BASE = "/var/tmp"' 'SNAPSHOT_BASE = "."'
    python3 -I -B verifier/release_verify.py "$version" ${pins.arch} tar \
      "${verifier.manifest}" "${verifier.signature}" '${archiveName}' \
      --allowed-signers "${verifier.allowedSigners}"
    mkdir -m 700 staged
    sourceRoot=$(python3 -I -B verifier/release_payload.py \
      "$version" ${pins.arch} '${archiveName}' staged)
    runHook postUnpack
  '';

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
