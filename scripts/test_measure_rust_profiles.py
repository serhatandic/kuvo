"""The native profile experiment's controls, without compiling or running a program."""
import importlib.util
from pathlib import Path
from unittest import TestCase, mock

spec = importlib.util.spec_from_file_location("profiles", Path(__file__).with_name("measure-rust-profiles.py"))
profiles = importlib.util.module_from_spec(spec)
spec.loader.exec_module(profiles)


class Profiles(TestCase):
    def test_only_the_two_settings_and_cold_targets_vary(self):
        with mock.patch.dict(profiles.os.environ, {}, clear=True), mock.patch.object(profiles, "guard"), \
                mock.patch.object(profiles.sp, "Popen") as start:
            start.return_value.returncode = 0
            start.return_value.poll.return_value = 0
            for index, (lto, units) in enumerate([("fat", 1), ("thin", 1), ("thin", 4)]):
                folder = Path("throwaway") / str(index)
                profiles.build(folder, "pinned", lto, units, 0)
                args, options = start.call_args
                command = args[0]
                self.assertEqual(command[:6], ["scripts/cargo-box.sh", "build", "--locked", "--offline", "--profile", "measure"])
                self.assertIn('profile.measure.inherits="release"', command)
                self.assertIn(f'profile.measure.lto="{lto}"', command)
                self.assertIn(f'profile.measure.codegen-units={units}', command)
                self.assertEqual([command[i+1] for i, v in enumerate(command) if v == "--target"], ["aarch64-apple-darwin"])
                self.assertNotIn("--release", command)
                self.assertTrue(set(profiles.PROGRAMS).issubset(command))
                env = options["env"]
                self.assertEqual(env["CARGO_TARGET_DIR"], str(folder/"target"))
                self.assertEqual((env["CARGO_INCREMENTAL"], env["RUSTC_WRAPPER"], env["CARGO_BUILD_JOBS"]), ("0", "", "2"))
                self.assertEqual(env["GITHUB_SHA"], "pinned")
                self.assertEqual(env["MACOSX_DEPLOYMENT_TARGET"], "13.0")
                self.assertNotIn("KUVO_APP_VERSION", env)

    def test_ready_requires_the_generation_that_published_the_listener(self):
        record = dict(port=1234, password="fixture", generation="this run")
        with mock.patch.object(profiles.http.client, "HTTPConnection") as connect:
            reply = connect.return_value.getresponse.return_value
            reply.status = 200
            reply.read.return_value = b'{"serverGeneration":"previous"}'
            with self.assertRaisesRegex(RuntimeError, "generation"):
                profiles.ready(record)
            connect.assert_called_once_with("127.0.0.1", 1234, timeout=15)
            request = connect.return_value.request.call_args
            self.assertEqual(request.args, ("GET", "/kuvo/info"))
            self.assertEqual(request.kwargs["headers"]["x-kuvo-route-version"], "1")
            connect.return_value.close.assert_called_once()
            reply.read.return_value = b'{"serverGeneration":"this run"}'
            profiles.ready(record)

    def test_pressure_swap_or_low_disk_stops_before_cargo(self):
        for pressure, swap, free in [(2, 10, 30), (1, 11, 30), (1, 10, 19)]:
            with mock.patch.object(profiles, "memory", return_value=(pressure, swap)), \
                    mock.patch.object(profiles.shutil, "disk_usage") as disk, mock.patch.object(profiles.sp, "Popen") as start:
                disk.return_value.free = free * 1024**3
                with self.assertRaises(RuntimeError):
                    profiles.build(Path("unused"), "pinned", "fat", 1, 10)
                start.assert_not_called()

    def test_failed_build_does_not_continue_to_the_runtime_check(self):
        with mock.patch.object(profiles, "guard"), mock.patch.object(profiles.sp, "Popen") as start:
            start.return_value.poll.return_value = 17
            start.return_value.returncode = 17
            with self.assertRaisesRegex(RuntimeError, "17"):
                profiles.build(Path("unused"), "pinned", "thin", 4, 0)
            self.assertEqual(start.call_count, 1)
