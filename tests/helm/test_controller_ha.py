"""Helm と PyYAML で実行。クラスタやコンテナランタイムは不要。"""

import os
from pathlib import Path
import subprocess
import tempfile
import unittest

import yaml


CHART = Path(__file__).resolve().parents[2] / "charts/mem-density"
HA = ("applyTaints=true", "replicas=2", "leaderElection.enabled=true")


def render(*values):
    cmd = ["helm", "template", "mem-density", str(CHART),
           "--show-only", "templates/controller-deployment.yaml"]
    for value in values:
        cmd.extend(["--set", f"controller.{value}"])
    return subprocess.run(cmd, capture_output=True, text=True)


def controller(*values):
    result = render(*values)
    if result.returncode:
        raise AssertionError(result.stderr)
    return yaml.safe_load(result.stdout)["spec"]["template"]["spec"]["containers"][0]


class ControllerStartup(unittest.TestCase):
    def test_single_replica_keeps_image_entrypoint(self):
        for values in ((), ("applyTaints=true",)):
            container = controller(*values)
            self.assertNotIn("command", container)
            self.assertEqual(container["args"][0], "run")
            self.assertNotIn("--leader-elect", container["args"])

    def test_election_guard_is_present_before_scale_out(self):
        for active in ("true", "false"):
            single = controller(f"applyTaints={active}", "leaderElection.enabled=true")
            self.assertIn("command", single)
            self.assertEqual(single["command"], controller(*HA)["command"])
            self.assertIn("--leader-elect", single["args"])

    def test_multiple_writers_require_election(self):
        result = render("applyTaints=true", "replicas=2")
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("leaderElection.enabled", result.stderr)

    def test_ha_checks_binary_before_run(self):
        with tempfile.TemporaryDirectory() as tmp:
            binary = Path(tmp, "density-controller")
            # 旧版は未知のフラグを無視する。run への到達自体を検出する。
            binary.write_text("""#!/bin/sh
case "$1" in
  help|--help) echo "$HELP_TEXT"; exit "$HELP_STATUS" ;;
  run) printf '%s\\n' "$$" "$@" > "$MARKER" ;;
  *) exit 2 ;;
esac
""")
            binary.chmod(0o755)
            for tag, help_text, status, allowed in (
                ("", "run [--apply-taints]", 0, False),
                ("mirror", "run [--apply-taints]", 0, False),
                ("broken", "run [--leader-elect]", 1, False),
                ("e2e", "run [--leader-elect]", 0, True),
            ):
                with self.subTest(tag=tag):
                    started = Path(tmp, f"started-{tag}")
                    container = controller(*HA, f"image.tag={tag}", "currency=EUR $(echo test)")
                    args = container["args"]
                    self.assertIn("--leader-elect", args)
                    self.assertIn("--apply-taints", args)
                    self.assertIn("EUR $(echo test)", args)
                    command = container.get("command", ["density-controller"])
                    env = dict(os.environ, PATH=f"{tmp}:/usr/bin:/bin",
                               HELP_TEXT=help_text, HELP_STATUS=str(status), MARKER=str(started))
                    with subprocess.Popen(command + args, env=env, cwd=tmp,
                                          stderr=subprocess.PIPE, text=True) as proc:
                        _, error = proc.communicate(timeout=5)
                    if allowed:
                        self.assertEqual(proc.returncode, 0, error)
                        self.assertEqual(started.read_text().splitlines(), [str(proc.pid), *args])
                    else:
                        self.assertFalse(started.exists(), "non-HA binary reached run")
                        self.assertNotEqual(proc.returncode, 0)
                        self.assertIn("--leader-elect", error)


if __name__ == "__main__":
    unittest.main()
