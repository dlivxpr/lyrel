import tempfile
import unittest
from pathlib import Path

from check_cargo_sources import source_violations


ROOT_MANIFEST = """
[package]
name = "lyrel"
version = "1.0.0"

[workspace]
members = ["crates/*"]
exclude = ["crates/excluded"]

[workspace.dependencies]
shared = { package = "wire", path = "crates/wire" }

[dependencies]
serde = "1"
shared = { workspace = true }
"""

MEMBER_MANIFEST = """
[package]
name = "wire"
version = "1.0.0"
repository = "https://example.test/wire"
"""

LOCK = """
version = 4

[[package]]
name = "lyrel"
version = "1.0.0"

[[package]]
name = "wire"
version = "1.0.0"

[[package]]
name = "serde"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
"""


class CargoSourceTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.write("Cargo.toml", ROOT_MANIFEST)
        self.write("Cargo.lock", LOCK)
        self.write("crates/wire/Cargo.toml", MEMBER_MANIFEST)

    def write(self, name, contents):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(contents, encoding="utf-8")

    def check(self):
        return list(source_violations(self.root))

    def test_workspace_registry_and_reused_source_are_allowed(self):
        self.write("crates/wire/UPSTREAM.toml", 'license = "MIT"\ngit = "https://example.test/approved"\n')
        self.write("crates/wire/src/reused.rs", "// Fixed source adaptation\n")
        self.write("crates/wire/Cargo.toml", MEMBER_MANIFEST + """
[target.'cfg(unix)'.dev-dependencies]
helper = { version = "2", registry = "crates-io" }
""")
        self.write(".cargo/config.toml", 'include = ["extra.toml", { path = "local.toml", optional = true }]\n')
        self.write(".cargo/extra.toml", '[alias]\ndev = "run"\n')
        self.assertEqual(self.check(), [])

    def test_git_is_rejected_even_in_an_unused_workspace_declaration(self):
        self.write("Cargo.toml", ROOT_MANIFEST + '\n[workspace.dependencies.unused]\n"git" = "https://example.test/unused"\n')
        self.assertEqual(self.check(), ["Cargo.toml [workspace.dependencies] unused: Git dependency is not allowed"])

    def test_target_specific_foreign_paths_are_rejected(self):
        for target in ("vendor/dependency", "crates/excluded"):
            with self.subTest(target=target):
                self.write(f"{target}/Cargo.toml", '[package]\nname = "foreign"\nversion = "1.0.0"\n')
                self.write("crates/wire/Cargo.toml", MEMBER_MANIFEST + f"""
[target.'cfg(unix)'.build-dependencies.foreign]
path = "../../{target}"
""")
                self.assertEqual(self.check(), [
                    f"{Path('crates/wire/Cargo.toml')} [target.cfg(unix).build-dependencies] foreign: "
                    "path dependency must point to a workspace member",
                ])

    def test_manifest_patch_is_rejected_before_it_reaches_the_lockfile(self):
        self.write("Cargo.toml", ROOT_MANIFEST + '\n["patch".crates-io]\nunused = { path = "crates/wire" }\n')
        self.assertEqual(self.check(), ["Cargo.toml: [patch] overrides are not allowed"])

    def test_config_patches_are_rejected_with_an_unchanged_lockfile(self):
        self.write(".cargo/config", 'include = ["extra.toml"]\n')
        self.write(".cargo/extra.toml", 'patch.crates-io.unused.git = "https://example.test/unused"\n')
        self.assertEqual(self.check(), [f"{Path('.cargo/extra.toml')}: Cargo source override 'patch' is not allowed"])

    def test_source_replacement_is_rejected_with_an_unchanged_lockfile(self):
        self.write(".cargo/config.toml", """
[source.crates-io]
replace-with = "local"
[source.local]
directory = "vendor"
""")
        self.assertEqual(self.check(), [f"{Path('.cargo/config.toml')}: Cargo source override 'source' is not allowed"])

    def test_alternate_registry_is_rejected_even_when_not_resolved(self):
        self.write("Cargo.toml", ROOT_MANIFEST + 'foreign = { version = "1", registry = "other", optional = true }\n')
        self.assertEqual(self.check(), ["Cargo.toml [dependencies] foreign: dependency must use crates.io"])

    def test_lockfile_rejects_non_registry_sources_and_unused_patches(self):
        for source in ('source = "git+https://example.test/indirect#1234"',
                       'source = "registry+https://example.test/index"', ""):
            with self.subTest(source=source):
                self.write("Cargo.lock", LOCK + '\n[[package]]\nname = "foreign"\nversion = "1.0.0"\n' + source)
                self.assertEqual(self.check(), ["Cargo.lock: foreign 1.0.0 must be a workspace member or come from crates.io"])
        self.write("Cargo.lock", LOCK + '\n[[patch.unused]]\nname = "unused"\nversion = "1.0.0"\n')
        self.assertEqual(self.check(), ["Cargo.lock: patch entries are not allowed"])


if __name__ == "__main__":
    unittest.main()
