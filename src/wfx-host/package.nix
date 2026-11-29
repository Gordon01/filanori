{ ... }:
{
  perSystem =
    { pkgs, ... }:
    let
      wfx-host = pkgs.rustPlatform.buildRustPackage {
        pname = "wfx-host";
        version = (fromTOML (builtins.readFile ../../Cargo.toml)).workspace.package.version;
        src = ../..;
        cargoLock.lockFile = ../../Cargo.lock;
        cargoBuildFlags = [
          "-p"
          "wfx-host"
        ];
        # Tests build and load wfx-mock and fs_plugin via nested cargo.
        cargoTestFlags = [
          "-p"
          "wfx-host"
        ];

        meta = {
          description = "Double Commander-compatible WFX host library and CLI";
          mainProgram = "wfx-host";
          platforms = pkgs.lib.platforms.unix;
        };
      };
    in
    {
      packages = { inherit wfx-host; };
      checks = { inherit wfx-host; };
    };
}
