{
  nixpkgsPath,
  inputsDir,
  rexFixture,
  rehearsalId,
}:
let
  pins = import ../pins.nix;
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
  repo = ../../..;
  source = lib.fileset.toSource {
    root = repo;
    fileset = lib.fileset.unions [
      ../default.nix
      ../pins.nix
      (repo + "/Cargo.toml")
      (repo + "/scripts/release_manifest.py")
      (repo + "/scripts/release_payload.py")
      (repo + "/scripts/release_verify.py")
      (repo + "/scripts/test-nix-package.sh")
      (repo + "/tools/lab/close_gate.py")
      (repo + "/tools/lab/ownership_audit.py")
      (repo + "/tools/lab/relay.py")
      (repo + "/tools/lab/resume_audit.py")
    ];
  };
  release = builtins.fromJSON (builtins.readFile (/. + "${inputsDir}/release-pins.json"));
  archiveName = "rex-ox-${release.version}-linux-${pins.arch}.tar.gz";
  expectedInputs = lib.genAttrs [
    "allowed-signers"
    archiveName
    "manifest.json"
    "manifest.json.sig"
    "release-pins.json"
  ] (_: "regular");
  inputs = assert lib.assertMsg (builtins.readDir (/. + inputsDir) == expectedInputs)
    "Use an input directory that contains only the archive, public verification files and pins.";
    builtins.path {
      path = /. + inputsDir;
      name = "rex-ox-nixos-inputs";
    };
  manifest = builtins.fromJSON (builtins.readFile "${inputs}/manifest.json");
  recipe = import ../default.nix {
    inherit nixpkgsPath;
    releasePins = "${inputsDir}/release-pins.json";
    archive = "${inputsDir}/${archiveName}";
    manifest = "${inputsDir}/manifest.json";
    signature = "${inputsDir}/manifest.json.sig";
    allowedSigners = "${inputsDir}/allowed-signers";
  };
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
        python3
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
    archive_name = ${builtins.toJSON archiveName}
    rex = ${builtins.toJSON "${rex}"}
    expected_out = ${builtins.toJSON (builtins.unsafeDiscardStringContext recipe.outPath)}
    version = ${builtins.toJSON release.version}
    commit = ${builtins.toJSON manifest.commit}
    rehearsal_id = ${builtins.toJSON rehearsalId}
  '' + builtins.readFile ./desktop.py;
}
