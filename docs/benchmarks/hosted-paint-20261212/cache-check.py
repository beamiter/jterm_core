"""Run the archive comparison and parser stress tests on a private engine copy."""
from pathlib import Path
import shutil
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent


def main():
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        shutil.copytree(HERE.parents[2] / "crates/jterm_engine", root / "engine",
                        ignore=shutil.ignore_patterns("target", ".git"))
        src = root / "engine/src"
        shutil.copyfile(HERE / "grid-oracle.rs", src / "grid/grid_oracle.rs")
        with (src / "grid.rs").open("a") as f:
            f.write('\n#[cfg(test)]\n#[path = "grid/grid_oracle.rs"]\nmod grid_oracle;\n')
        with (src / "terminal/tests.rs").open("a") as f:
            for fixture in (HERE / "terminal-oracle.rs", HERE.with_name("hosted-streaming-20261212") / "stress.rs"):
                f.write("\n" + fixture.read_text())
        # Reset each archive lookup only in the designated reference terminal.
        screen = src / "screen.rs"
        contents = screen.read_text()
        for method in ("capture_archive_row", "capture_hidden_primary_row"):
            token = f"pub(crate) fn {method}("
            if contents.count(token) != 1:
                raise ValueError(f"changed {method} signature")
            start = contents.index("{", contents.index(token)) + 1
            contents = contents[:start] + """
        #[cfg(test)]
        REVIEW_R4_COLD_ARCHIVE.with(|flag| {
            if flag.get() { self.wide_archive_cache = WideArchiveCache::default(); }
        });""" + contents[start:]
        contents += """
#[cfg(test)]
thread_local! {
    pub(crate) static REVIEW_R4_COLD_ARCHIVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}
"""
        screen.write_text(contents)
        subprocess.run(["cargo", "test", "--locked", "--manifest-path",
                        root / "engine/Cargo.toml", "--lib", "--", "r4_hot_", "stress_"], check=True)


if __name__ == "__main__":
    main()
