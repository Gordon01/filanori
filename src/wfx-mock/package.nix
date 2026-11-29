{ ... }:
{
  perSystem =
    { pkgs, ... }:
    {
      packages.wfx-mock = pkgs.rustPlatform.buildRustPackage {
        pname = "wfx-mock";
        version = (fromTOML (builtins.readFile ../../Cargo.toml)).workspace.package.version;
        src = ../..;
        cargoLock.lockFile = ../../Cargo.lock;
        cargoBuildFlags = [
          "-p"
          "wfx-mock"
        ];
        cargoTestFlags = [
          "-p"
          "wfx-mock"
        ];

        installPhase = ''
          runHook preInstall
          install -Dm755 \
            "target/${pkgs.stdenv.hostPlatform.rust.rustcTarget}/release/libwfx_mock${pkgs.stdenv.hostPlatform.extensions.sharedLibrary}" \
            "$out/wfx-mock.wfx"
          runHook postInstall
        '';

        meta.description = "Scripted WFX plugin that records host calls";
      };
    };
}
