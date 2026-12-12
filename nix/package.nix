{ lib, rustPlatform, fetchurl, runCommand, makeWrapper, pkg-config, openssl, aws-lc, zstd, zlib
, openssh, gitMinimal, python3, coreutils }:
let
  # Keep the large CLI separate from the Rust build and its binary cache.
  cli = fetchurl {
    url = "https://registry.npmjs.org/@openai/codex/-/codex-0.177.3-linux-x64.tgz";
    hash = "sha256-Hwc74sdOXiN35+BZC6QosWOPOOIpObwXlvjZBAGHwAg=";
  };
  codex = runCommand "dock-codex-0.177.3" { } ''
    mkdir -p $out/bin
    tar xzf ${cli} -C $out/bin --strip-components=4 package/vendor/x86_64-unknown-linux-musl/bin/codex
    $out/bin/codex --version
  '';
  unwrapped = rustPlatform.buildRustPackage {
    pname = "dock";
    version = "0.1.0";
    src = lib.fileset.toSource {
      root = ../.;
      fileset = lib.fileset.unions [ ../Cargo.toml ../Cargo.lock ../src ../skills ../tests ];
    };
    cargoLock = {
      lockFile = ../Cargo.lock;
      outputHashes = {
        "codex-agent-identity-0.177.3" = "sha256-+F6+o65JDjYEDPFZ0GNbDdnQuarpK1mVULhpjVS+3P0=";
        "tokio-tungstenite-0.28.0" = "sha256-fTNFTRNKyV6gwpoYzqKfBG1VKbF5Foh3OLwj9gkf44M=";
        "tungstenite-0.27.0" = "sha256-iskbqB2ebP+4iyRE4Ve5TgGXt9z12/Dpznhmwh0wrvI=";
      };
    };
    nativeBuildInputs = [ pkg-config ];
    buildInputs = [ openssl aws-lc zstd zlib ];
    nativeCheckInputs = [ openssh ];
    env.CARGO_PROFILE_RELEASE_OPT_LEVEL = "1";
    env.CARGO_PROFILE_TEST_DEBUG = "0";
    checkType = "release";
    postInstall = ''
      install -Dm644 skills/dock/SKILL.md $out/share/dock/SKILL.md
    '';
  };
in runCommand "dock-${unwrapped.version}" {
  nativeBuildInputs = [ makeWrapper ];
  passthru = { inherit unwrapped; };
  meta.mainProgram = "dock";
} ''
  mkdir -p $out/bin
  ln -s ${unwrapped}/share $out/share
  makeWrapper ${unwrapped}/bin/dock $out/bin/dock \
    --prefix PATH : ${lib.makeBinPath [ codex openssh gitMinimal python3 coreutils ]}
  $out/bin/dock skill | cmp - $out/share/dock/SKILL.md
''
