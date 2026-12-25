"""Validate installation into another project without a daemon or Atlas source tree."""
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]


class DistributionContract(unittest.TestCase):
    def setUp(self):
        self.directory = tempfile.TemporaryDirectory(prefix="atlas-consumer-")
        self.addCleanup(self.directory.cleanup)
        self.project = Path(self.directory.name).resolve()
        self.empty_env = self.project / "empty.env"
        self.empty_env.write_text("")
        self.existing = self.project / "compose.yaml"
        self.existing.write_text("""services:
  application-db:
    image: postgres:17
    environment:
      POSTGRES_DB: ${POSTGRES_DB}
      POSTGRES_PASSWORD: ${POSTGRES_PASSWORD}
    volumes:
      - application-db:/var/lib/postgresql/data
volumes:
  application-db:
""")
        self.env = {k: v for k, v in os.environ.items()
                    if not k.startswith(("ATLAS_", "POSTGRES_", "PG", "COMPOSE_"))}
        self.env.update({
            "ATLAS_IMAGE": "registry.example.invalid/team/code-atlas:contract",
            "ATLAS_DB_IMAGE": "postgres:17-bookworm",
            "ATLAS_POSTGRES_PASSWORD": "atlas-test-quoted'password#[]",
            "ATLAS_AGENT_TOKEN": "contract-agent",
            "ATLAS_REVIEW_TOKEN": "contract-reviewer",
            "ATLAS_HOST_PORT": "18080",
            "POSTGRES_DB": "unrelated-project",
            "POSTGRES_PASSWORD": "unrelated-password",
            "POSTGRES_USER": "unrelated-user",
        })

    def compose(self, *files, project=None):
        command = ["docker", "compose", "--env-file", str(self.empty_env),
                   "--project-directory", str(project or self.project), "-p", "atlas-contract"]
        for file in files:
            command.extend(["-f", str(file)])
        return subprocess.run(command + ["config", "--format", "json"], env=self.env,
                              text=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE)

    def model(self, *files, project=None):
        result = self.compose(*files, project=project)
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads(result.stdout)

    def assert_consumer(self, model):
        self.assertIn("atlas-db", model["services"])
        db = model["services"]["atlas-db"]
        self.assertEqual(db["image"], self.env["ATLAS_DB_IMAGE"])
        self.assertEqual(db["environment"]["POSTGRES_PASSWORD"],
                         self.env["ATLAS_POSTGRES_PASSWORD"])
        self.assertEqual(db["environment"]["POSTGRES_DB"], "atlas")
        database = next(v for v in db["volumes"] if v["target"] == "/var/lib/postgresql/data")
        self.assertEqual(database["source"], "atlas-postgres")
        self.assertEqual(model["volumes"]["atlas-postgres"]["name"], "atlas-contract_atlas-postgres")

        atlas = model["services"]["atlas"]
        self.assertNotIn("build", atlas)
        self.assertEqual(atlas["image"], self.env["ATLAS_IMAGE"])
        self.assertNotIn("container_name", atlas)
        self.assertIn("atlas-db", atlas.get("depends_on", {}))
        env = atlas["environment"]
        self.assertEqual(env["PGPASSWORD"], self.env["ATLAS_POSTGRES_PASSWORD"])
        self.assertEqual(env["PGUSER"], env.get("PGUSER", "atlas"))
        self.assertEqual(env["PGDATABASE"], "atlas")
        self.assertEqual(env.get("ATLAS_PROJECT_ROOT"), "/project")
        self.assertEqual(env.get("ATLAS_BIND"), "0.0.0.0:8080")
        self.assertEqual(env.get("ATLAS_DATABASE_URL"), "host=atlas-db connect_timeout=5")
        self.assertEqual(json.loads(env["ATLAS_ALLOWED_ORIGINS"]),
                         ["http://localhost:18080", "http://127.0.0.1:18080"])
        moved = {"ATLAS_WATCH_DIRS", "ATLAS_EXCLUDE", "ATLAS_INCLUDE_VENDOR",
                 "ATLAS_DECLARATION_PATHS", "ATLAS_LANGUAGE_PLUGINS", "ATLAS_FRAMEWORK_PLUGINS",
                 "ATLAS_PHP_VERSION", "ATLAS_MAX_FILE_BYTES", "ATLAS_MAX_ANALYSIS_BYTES",
                 "ATLAS_MAX_GRAPH_ELEMENTS", "ATLAS_ANALYSIS_TIMEOUT_SECS", "ATLAS_DEBOUNCE_MS",
                 "ATLAS_POLL_MS", "ATLAS_GREP_MAX_FILE_BYTES", "ATLAS_TEST_PATHS",
                 "ATLAS_MAX_CONTEXT_NODES", "ATLAS_MAX_CONTEXT_DEPTH", "ATLAS_MAX_REQUEST_BYTES"}
        self.assertEqual(sorted(moved & set(env)), [])
        source = next(v for v in atlas["volumes"] if v["target"] == "/project")
        self.assertEqual(Path(source["source"]), self.project)
        self.assertTrue(source["read_only"])
        self.assertFalse(source.get("bind", {}).get("create_host_path", False))
        atlas_dir = next(v for v in atlas["volumes"] if v["target"] == "/project/.atlas")
        self.assertEqual(Path(atlas_dir["source"]), self.project / ".atlas")
        self.assertFalse(atlas_dir.get("read_only", False))
        self.assertFalse(any(v["target"] == "/var/lib/postgresql/data" for v in atlas["volumes"]))

    def test_full_compose_installs_inside_unrelated_project_without_checkout(self):
        model = self.model(self.existing, ROOT / "docker-compose.yml")
        self.assert_consumer(model)
        self.assertEqual(model["services"]["application-db"]["environment"]["POSTGRES_DB"],
                         "unrelated-project")
        self.assertFalse((self.project / "Dockerfile").exists())

    def test_copyable_example_is_self_contained(self):
        fragment = self.project / "atlas.yaml"
        fragment.write_text((ROOT / "examples/compose.atlas.yml").read_text())
        self.assert_consumer(self.model(self.existing, fragment))

    def test_default_image_uses_owner_registry_and_never_builds(self):
        self.env.pop("ATLAS_IMAGE")
        self.env.pop("ATLAS_DB_IMAGE")
        model = self.model(ROOT / "docker-compose.yml")
        atlas = model["services"]["atlas"]
        self.assertEqual(atlas["image"], "drlenux/memory-tools:0.7.0")
        self.assertEqual(model["services"]["atlas-db"]["image"],
                         "pgvector/pgvector:pg17")
        self.assertEqual(model["services"]["ollama"]["image"], "ollama/ollama:latest")
        self.assertEqual(model["services"]["atlas"]["environment"]["ATLAS_OLLAMA_URL"],
                         "http://ollama:11434")
        self.assertNotIn("build", atlas)

    def test_every_file_names_the_same_image_version(self):
        published = re.search(r"memory-tools:([\d.]+\d)",
                              (ROOT / "docker-compose.build.yml").read_text())[1]
        for name in ["docker-compose.yml", "examples/compose.atlas.yml", ".env.example",
                     "README.md", "docs/distribution.md"]:
            with self.subTest(name):
                versions = re.findall(r"memory-tools:([\d.]+\d)", (ROOT / name).read_text())
                self.assertEqual(set(versions), {published})

    def test_the_program_reports_the_version_of_its_image(self):
        image = re.search(r"memory-tools:([\d.]+\d)",
                          (ROOT / "docker-compose.build.yml").read_text())[1]
        program = re.search(r'^version = "(.+)"$', (ROOT / "Cargo.toml").read_text(), re.M)[1]
        self.assertEqual(program, image, "an older program would offer an update to itself")

    def test_explicit_database_overrides_are_consistent(self):
        self.env.update(ATLAS_POSTGRES_DB="atlas_custom", ATLAS_POSTGRES_USER="atlas_custom_user")
        for file in [ROOT / "docker-compose.yml", ROOT / "examples/compose.atlas.yml"]:
            model = self.model(file)
            db = model["services"]["atlas-db"]["environment"]
            app = model["services"]["atlas"]["environment"]
            self.assertEqual(db["POSTGRES_DB"], "atlas_custom")
            self.assertEqual(db["POSTGRES_USER"], "atlas_custom_user")
            self.assertEqual(app["PGDATABASE"], "atlas_custom")
            self.assertEqual(app["PGUSER"], "atlas_custom_user")

    def test_indexing_workers_are_forwarded_in_both_consumer_recipes(self):
        for file in [ROOT / "docker-compose.yml", ROOT / "examples/compose.atlas.yml"]:
            env = self.model(file)["services"]["atlas"]["environment"]
            self.assertEqual(env.get("ATLAS_INDEX_WORKERS"), "0")
        self.env.update(ATLAS_INDEX_WORKERS="4", ATLAS_CPU_LIMIT="4")
        for file in [ROOT / "docker-compose.yml", ROOT / "examples/compose.atlas.yml"]:
            atlas = self.model(file)["services"]["atlas"]
            self.assertEqual(atlas["environment"]["ATLAS_INDEX_WORKERS"], "4")
            self.assertEqual(float(atlas["cpus"]), 4)

    def test_host_project_path_reaches_atlas_to_translate_worktrees(self):
        for file in [ROOT / "docker-compose.yml", ROOT / "examples/compose.atlas.yml"]:
            self.env["ATLAS_HOST_PROJECT_ROOT"] = str(self.project)
            env = self.model(file)["services"]["atlas"]["environment"]
            self.assertEqual(env.get("ATLAS_HOST_PROJECT_ROOT"), str(self.project))

    def test_foreign_postgres_password_cannot_configure_atlas(self):
        self.env.pop("ATLAS_POSTGRES_PASSWORD")
        result = self.compose(ROOT / "docker-compose.yml")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("ATLAS_POSTGRES_PASSWORD", result.stderr)

    def test_publisher_build_does_not_need_runtime_secrets(self):
        for key in ["ATLAS_POSTGRES_PASSWORD", "ATLAS_AGENT_TOKEN", "ATLAS_REVIEW_TOKEN"]:
            self.env.pop(key)
        model = self.model(ROOT / "docker-compose.build.yml", project=ROOT)
        atlas = model["services"]["atlas"]
        self.assertEqual(atlas["image"], self.env["ATLAS_IMAGE"])
        self.assertNotIn("atlas-db", model["services"])
        self.assertEqual(Path(atlas["build"]["context"]), ROOT)
        self.assertNotIn("environment", atlas)
        self.assertNotIn("volumes", atlas)


if __name__ == "__main__":
    unittest.main()
