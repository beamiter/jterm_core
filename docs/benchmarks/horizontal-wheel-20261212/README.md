Hosted GTK now forwards both wheel axes to mouse-aware applications. Vertical
scrolling emits buttons 4/5 and horizontal scrolling emits 6/7, with separate
fractional remainders. Vertical alternate-screen cursor fallback and existing
host modifier/history routing retain their previous policy.

`provenance.json` contains the failing Hosted baseline, four native VTE 0.84.1
scroll traces and all 28 passing Hosted cases on one binary. Each capture uses
an actual foreground PTY and XTEST wheel gestures in a private Xvfb. Coordinates
are calibrated by the first vertical event and then held fixed for every axis
at the same pointer location. The two widgets use different fonts, so their
absolute cell coordinates differ.

The cases cover SGR, legacy, UTF-8 and URXVT encodings; normal/application
alternate cursor fallback; a mouse-mode generation round trip; a focus cycle;
and existing Ctrl/Shift host routing. GTK unit checks cover fractional split
versus combined gestures, independent axes, direction reversal, count bounds
and generation retirement. Native XTEST events in this receipt are discrete.

The included witness/controller scripts preserve the executed temporary paths
under `/tmp/jterm-horizontal-wheel`. `hosted-probe.rs` is the exact public
RuntimeShell/TerminalPane entry point used for the native build. It was copied
into an isolated GTK crate's `examples/native_pixel_probe.rs`, compiled with
the pinned SDK image and run using the recorded controller command. The VTE
controller names its immutable Nix executable, whose resolved binary hash is
recorded. Existing VTE package acquisition details are in the adjacent
`libvte-0.84.1-20261211` receipt.

XTerm 411's separate physical button 6/7 press/release traces are retained as
additional evidence of button-code assignments. GTK delivers horizontal wheel
input as scroll gestures. The direct gesture oracle is VTE, which emits one
press report per wheel step and no synthetic release.
