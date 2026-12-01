{ ... }:
{
  perSystem =
    { pkgs, ... }:
    let
      phonecp = pkgs.rustPlatform.buildRustPackage {
        pname = "phonecp";
        version = (fromTOML (builtins.readFile ../../Cargo.toml)).workspace.package.version;
        src = ../..;
        cargoLock.lockFile = ../../Cargo.lock;
        cargoBuildFlags = [
          "-p"
          "phonecp"
        ];
        cargoTestFlags = [
          "-p"
          "phonecp"
        ];

        meta = {
          description = "Resumable file copying between phones and computers";
          mainProgram = "phonecp";
          platforms = pkgs.lib.platforms.unix;
        };
      };
    in
    {
      packages = {
        default = phonecp;
        inherit phonecp;
      };
    };
}
