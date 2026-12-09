{
  nixpkgsPath,
  inputsDir,
  rexFixture,
  rehearsalId,
  releaseSource ? "",
}:
let
  sigstore = releaseSource != "";
  repo = if sigstore then /. + releaseSource else ../../..;
  pins = import (repo + "/packaging/nix/pins.nix");
  nixpkgs = builtins.path {
    path = /. + nixpkgsPath;
    name = "nixpkgs-${pins.nixpkgs.rev}";
    sha256 = pins.nixpkgs.narHash;
  };
  pkgs = import nixpkgs {
    localSystem.system = pins.system;
    config = { };
    overlays = [ ];
  };
  inherit (pkgs) lib;
  # The guest must run the same tagged recipe and verifier that the host evaluated.
  source = lib.fileset.toSource {
    root = repo;
    fileset = lib.fileset.unions ([
      (repo + "/packaging/nix/default.nix")
      (repo + "/packaging/nix/pins.nix")
      (repo + "/Cargo.toml")
      (repo + "/scripts/release_manifest.py")
      (repo + "/scripts/release_payload.py")
      (repo + "/scripts/release_verify.py")
      (repo + "/scripts/test-nix-package.sh")
      (repo + "/tools/lab/close_gate.py")
      (repo + "/tools/lab/ownership_audit.py")
      (repo + "/tools/lab/relay.py")
      (repo + "/tools/lab/resume_audit.py")
    ] ++ lib.optionals sigstore [
      (repo + "/scripts/install-release.sh")
      (repo + "/scripts/stage-nix-release.py")
    ]);
  };
  release = builtins.fromJSON (builtins.readFile (/. + "${inputsDir}/release-pins.json"));
  archiveName = "rex-ox-${release.version}-linux-${pins.arch}.tar.gz";
  manifestName = if sigstore then "rex-ox-${release.version}-linux-${pins.arch}.manifest-v1.json" else "manifest.json";
  proofName = if sigstore then "${manifestName}.sigstore.json" else "manifest.json.sig";
  trustName = if sigstore then "cosign" else "allowed-signers";
  expectedInputs = lib.genAttrs [ archiveName manifestName proofName trustName "release-pins.json" ] (_: "regular");
  inputs = assert lib.assertMsg (builtins.readDir (/. + inputsDir) == expectedInputs)
    "Use an input directory that contains only the archive, public verification files and pins.";
    builtins.path {
      path = /. + inputsDir;
      name = "rex-ox-nixos-inputs";
    };
  manifest = builtins.fromJSON (builtins.readFile "${inputs}/${manifestName}");
  recipe = import (repo + "/packaging/nix/default.nix") ({
    inherit nixpkgsPath;
    releasePins = "${inputsDir}/release-pins.json";
    archive = "${inputsDir}/${archiveName}";
    manifest = "${inputsDir}/${manifestName}";
  } // (if sigstore then {
    bundle = "${inputsDir}/${proofName}";
    cosignBinary = "${inputsDir}/${trustName}";
  } else {
    signature = "${inputsDir}/${proofName}";
    allowedSigners = "${inputsDir}/${trustName}";
  }));
  # Only the server fixture uses the explicit loader. The clients must use
  # the recipe's patched ELFs and wrapped launchers.
  rexBinary = builtins.path {
    path = /. + rexFixture;
    name = "rex-server-1.0.1";
    recursive = false;
    sha256 = "302dffb09e4e0eb955bbc43119cf75357cc2955008f6137c1d690d15ebd8a32f";
  };
  rex = pkgs.writeShellScript "rex-fixture" ''
    exec ${lib.getLib pkgs.glibc}/lib/ld-linux-x86-64.so.2 \
      --library-path ${lib.getLib pkgs.glibc}/lib ${rexBinary} "$@"
  '';
in
# Include a fresh ID in the driver so Nix cannot reuse a previous VM result.
assert lib.assertMsg (builtins.match "[a-f0-9]{32}" rehearsalId != null) "Use a 32-character lowercase hex rehearsal ID.";
pkgs.testers.runNixOSTest {
  name = "rex-ox-desktop";
  qemu.forceAccel = true;
  requiredFeatures.kvm = true;
  globalTimeout = 1200;
  enableOCR = true;

  nodes.machine =
    { lib, pkgs, ... }:
    {
      virtualisation = {
        memorySize = 4096;
        cores = 2;
        diskSize = 6144;
        resolution = { x = 1280; y = 800; };
        useNixStoreImage = true;
        writableStore = true;
        writableStoreUseTmpfs = false;
        mountHostNixStore = false;
        useHostCerts = false;
        sharedDirectories = lib.mkForce { };
        restrictNetwork = true;
        vlans = [ ];
        # Replace the VM module's default SLiRP NIC rather than adding flags to it.
        qemu.networkingOptions = lib.mkForce [ "-nic none" ];
        # The guest needs the build inputs, never the realised Rex Ox output.
        additionalPaths = [
          recipe.inputDerivation
          source
          nixpkgs
          inputs
          rex
        ];
      };
      networking.useDHCP = false;
      nix = {
        channel.enable = false;
        settings = {
          sandbox = true;
          sandbox-fallback = false;
          substituters = lib.mkForce [ ];
          builders = lib.mkForce "";
          max-jobs = 1;
        };
      };

      users.users.demo = {
        isNormalUser = true;
        uid = 1000;
      };
      services.displayManager.autoLogin = {
        enable = true;
        user = "demo";
      };
      services.xserver = {
        enable = true;
        displayManager.lightdm.enable = true;
        desktopManager.xfce.enable = true;
      };
      services.dbus.enable = true;
      programs.ssh.startAgent = false;
      hardware.graphics.enable = true;
      environment.sessionVariables = {
        LIBGL_ALWAYS_SOFTWARE = "1";
        LP_NUM_THREADS = "2";
        VK_DRIVER_FILES = "${pkgs.mesa}/share/vulkan/icd.d/lvp_icd.x86_64.json";
      };
      xdg.portal = {
        enable = true;
        extraPortals = [ pkgs.xdg-desktop-portal-gtk ];
        config.xfce.default = [ "gtk" ];
      };
      fonts.packages = [ pkgs.dejavu_fonts ];
      environment.systemPackages = with pkgs; [
        binutils
        desktop-file-utils
        glib
        gtk3
        hicolor-icon-theme
        imagemagick
        jq
        # Verifiers tagged before v1.3.0 read certificate claims with cryptography.
        (if sigstore then python3.withPackages (ps: [ ps.cryptography ]) else python3)
        tesseract
        vulkan-tools
        wmctrl
        xauth
        xdotool
        xprop
        xrandr
        xdg-utils
        xfce4-terminal
      ];

      services.openssh = {
        enable = true;
        generateHostKeys = false;
        hostKeys = [{ path = "/run/nix-ssh/host"; type = "ed25519"; }];
        ports = [ 2222 ];
        listenAddresses = [{ addr = "127.0.0.1"; port = 2222; }];
        openFirewall = false;
        settings = {
          AllowUsers = [ "demo" ];
          AllowAgentForwarding = false;
          # OpenSSH shares the local forwarding permissions between TCP and Unix sockets.
          # The guest has no network interface other than loopback.
          AllowTcpForwarding = "local";
          AllowStreamLocalForwarding = "local";
          KbdInteractiveAuthentication = false;
          PasswordAuthentication = false;
          PermitRootLogin = "no";
          X11Forwarding = false;
        };
      };
      systemd.services.sshd.wantedBy = lib.mkForce [ ];
    };

  testScript = ''
    source = ${builtins.toJSON "${source}"}
    nixpkgs = ${builtins.toJSON "${nixpkgs}"}
    inputs = ${builtins.toJSON "${inputs}"}
    proof_mode = ${builtins.toJSON (if sigstore then "sigstore" else "openssh")}
    archive_name = ${builtins.toJSON archiveName}
    manifest_name = ${builtins.toJSON manifestName}
    proof_name = ${builtins.toJSON proofName}
    trust_name = ${builtins.toJSON trustName}
    rex = ${builtins.toJSON "${rex}"}
    expected_out = ${builtins.toJSON (builtins.unsafeDiscardStringContext recipe.outPath)}
    version = ${builtins.toJSON release.version}
    commit = ${builtins.toJSON manifest.commit}
    rehearsal_id = ${builtins.toJSON rehearsalId}
  '' + builtins.readFile ./desktop.py;
}
