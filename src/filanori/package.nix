{ ... }:
{
  perSystem =
    { pkgs, ... }:
    {
      packages = {
        filanori = pkgs.rustPlatform.buildRustPackage {
          pname = "filanori";
          version = (fromTOML (builtins.readFile ../../Cargo.toml)).workspace.package.version;
          src = ../..;
          cargoLock.lockFile = ../../Cargo.lock;
          cargoBuildFlags = [
            "-p"
            "filanori"
          ];
          cargoTestFlags = [
            "-p"
            "filanori"
          ];

          installPhase = ''
            runHook preInstall
            install -Dm755 \
              "target/${pkgs.stdenv.hostPlatform.rust.rustcTarget}/release/libfilanori.dylib" \
              "$out/filanori.wfx"
            runHook postInstall
          '';

          meta = {
            description = "Filanori Double Commander WFX plugin";
            platforms = pkgs.lib.platforms.darwin;
          };
        };
      };
    };
}
