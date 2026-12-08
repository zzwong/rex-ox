{
  nixpkgsPath,
  releasePins,
  archive,
  manifest,
  bundle ? null,
  cosignBinary ? null,
  signature ? null,
  allowedSigners ? null,
}:
let
  pins = import ./pins.nix;
  require = condition: message: if condition then true else throw "rex-ox: ${message}";
  localPath =
    path:
    assert require (builtins.substring 0 1 path == "/") "use absolute paths for local inputs";
    /. + path;
  localFile =
    label: input:
    let
      path = localPath input;
    in
    assert require (builtins.pathExists path) "local ${label} is missing";
    assert require (builtins.readFileType path == "regular") "local ${label} must be a regular file";
    path;
  sigstore = bundle != null && cosignBinary != null && signature == null && allowedSigners == null;
  openSsh = signature != null && allowedSigners != null && bundle == null && cosignBinary == null;
  release = builtins.fromJSON (builtins.readFile (localFile "release pins file" releasePins));
  inherit (release) version;
  workspaceVersion = (builtins.fromTOML (builtins.readFile ../../Cargo.toml)).workspace.package.version;
  archiveName = "rex-ox-${version}-linux-${pins.arch}.tar.gz";
  archivePath = localFile "archive" archive;
  manifestPath = localFile "manifest" manifest;
  cosignPath = localFile "Cosign binary" cosignBinary;
  # Cosign 3.1.6 for x86-64, also pinned in scripts/release_verify.py.
  cosignSha256 = "318a99ade4156a0c4113aa983b46c0a0830fa7896a096c63121ee47b610a94c6";
  cosign = builtins.path {
    path = cosignPath;
    name = "cosign";
    recursive = false;
    sha256 = cosignSha256;
  };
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
  payload = ../../scripts/release_payload.py;
  sigstoreTools = lib.fileset.toSource {
    root = ../../scripts;
    fileset = lib.fileset.unions [
      ../../scripts/stage-nix-release.py
      ../../scripts/install-release.sh
      ../../scripts/release_manifest.py
      ../../scripts/release_verify.py
      payload
    ];
  };
  bundlePath = localFile "Sigstore bundle" bundle;
  signaturePath = localFile "OpenSSH signature" signature;
  signersPath = localFile "OpenSSH allowed-signers file" allowedSigners;
in
assert require (sigstore || openSsh)
  "supply either bundle and cosignBinary or signature and allowedSigners, without mixing them";
assert require (
  builtins.isAttrs release && (release.arch or null) == pins.arch
  && builtins.isString (release.version or null)
  && builtins.match "(0|[1-9][0-9]*)[.](0|[1-9][0-9]*)[.](0|[1-9][0-9]*)" version != null
  && builtins.isString (release.sha256 or null)
  && builtins.match "[a-f0-9]{64}" release.sha256 != null
) "release pins must specify x86_64, a numeric version and a lowercase SHA-256";
assert require (version == workspaceVersion)
  "Use a checkout of tag v${version}. This checkout declares version ${workspaceVersion}.";
assert require (
  builtins.hashFile "sha256" archivePath == release.sha256 && builtins.baseNameOf archive == archiveName
) "local archive name or SHA-256 does not match the release pins";
assert require (!sigstore || builtins.hashFile "sha256" cosignPath == cosignSha256)
  "local Cosign binary does not match the pinned SHA-256";
pkgs.stdenv.mkDerivation {
  pname = "rex-ox";
  inherit version;
  src = builtins.path {
    path = archivePath;
    name = archiveName;
    recursive = false;
    sha256 = release.sha256;
  };

  nativeBuildInputs = with pkgs; [
    autoPatchelfHook
    makeWrapper
  ] ++ lib.optionals sigstore [
    bash
    (python3.withPackages (ps: [ ps.cryptography ]))
  ] ++ lib.optionals openSsh [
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
  '' + (if sigstore then ''
    sourceRoot=$(python3 -I -B "${sigstoreTools}/stage-nix-release.py" "$version" "$NIX_BUILD_TOP" \
      "$src" "${manifestPath}" "${bundlePath}" "${cosign}")
  '' else ''
    cp "$src" '${archiveName}'
    mkdir verifier
    cp "${../../scripts/release_verify.py}" verifier/release_verify.py
    cp "${../../scripts/release_manifest.py}" verifier/release_manifest.py
    cp "${payload}" verifier/release_payload.py
    python3 -I -B verifier/release_verify.py "$version" ${pins.arch} tar \
      "${manifestPath}" "${signaturePath}" '${archiveName}' \
      --allowed-signers "${signersPath}" --snapshot-dir "$NIX_BUILD_TOP"
    mkdir -m 700 staged
    sourceRoot=$(python3 -I -B verifier/release_payload.py \
      "$version" ${pins.arch} '${archiveName}' staged)
  '') + ''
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
