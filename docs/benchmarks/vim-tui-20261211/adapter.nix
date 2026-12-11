let pkgs = (builtins.getFlake "https://releases.nixos.org/nixpkgs/nixpkgs-27.05pre1138872.9215894a320d/nixexprs.tar.zst").legacyPackages.x86_64-linux; in pkgs.stdenv.mkDerivation {
 name = "jterm-libvte-unicode-peer";
 src = ../../../scripts/terminal-performance/libvte-unicode-peer.c;
 dontUnpack = true;
 nativeBuildInputs = [ pkgs.pkg-config ];
 buildInputs = [ pkgs.vte pkgs.gtk3 ];
 buildPhase = ''$CC -std=c11 -Wall -Wextra -O3 $src $(pkg-config --cflags --libs vte-2.91) -lutil -o libvte-peer'';
 installPhase = ''mkdir -p $out/bin; cp libvte-peer $out/bin/'';
}
