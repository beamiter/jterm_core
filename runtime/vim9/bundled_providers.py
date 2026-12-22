"""Expose the pinned JVide providers individually to the real Vim fixtures."""

import argparse
from pathlib import Path

PROVIDERS = ("simplecc", "simplegit", "simplewhichkey", "simpleplug", "simpletree", "simpleline")


def link(source, destination):
    target = source.resolve(strict=True)
    destination.parent.mkdir(parents=True, exist_ok=True)
    if destination.is_symlink() and destination.resolve() == target:
        return
    destination.symlink_to(target, target_is_directory=target.is_dir())


def prepare(checkout, output):
    runtime = checkout / "runtime"
    for name in PROVIDERS:
        plugin = output / name
        # Only this plugin's entry script may run. The autoload tree is
        # shared, just as in a normal JVide process.
        link(runtime / "plugin" / f"{name}.vim", plugin / "plugin" / f"{name}.vim")
        link(runtime / "autoload", plugin / "autoload")
    link(checkout / "test/fixtures/simplecc_daemon.sh", output / "simplecc/test/fake_daemon.sh")
    for name, fixture in (("simplegit", "simplegit_fake_daemon.py"), ("simpleplug", "fake_plug_daemon.py")):
        link(checkout / "test/runtime" / name / fixture, output / name / "tests" / fixture)
    link(Path(__file__).with_name("tree_listing_fixture.py"), output / "simpletree/tests/fake_tree_daemon.py")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("checkout", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    prepare(args.checkout, args.output)
