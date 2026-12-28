"""The native profile experiment's controls, without compiling or running a program."""
import importlib.util
from pathlib import Path
import tempfile
from unittest import TestCase, mock

spec = importlib.util.spec_from_file_location("profiles", Path(__file__).with_name("measure-rust-profiles.py"))
profiles = importlib.util.module_from_spec(spec)
spec.loader.exec_module(profiles)


class Profiles(TestCase):
    def test_only_the_settings_jobs_and_cold_targets_vary(self):
        with mock.patch.dict(profiles.os.environ, {}, clear=True), mock.patch.object(profiles, "memory", return_value=(2, 10)), \
                tempfile.TemporaryDirectory() as scratch, mock.patch.object(profiles.sp, "Popen") as start, \
                mock.patch.object(profiles.shutil, "disk_usage", return_value=mock.Mock(free=2**50)):
            start.return_value.returncode = 0
            start.return_value.poll.return_value = 0
            for index, (lto, units, jobs) in enumerate([("fat", 1, 2), ("thin", 1, 10), ("thin", 4, 10)]):
                folder = Path(scratch) / str(index)
                profiles.build(folder, "pinned", lto, units, jobs)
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
                self.assertEqual((env["CARGO_INCREMENTAL"], env["CARGO_BUILD_JOBS"]), ("0", str(jobs)))
                self.assertEqual(Path(env["RUSTC_WRAPPER"]).name, "rustc-in-turn.sh" if jobs > 2 else "")
                self.assertEqual(env["KUVO_RELEASE_BUILD"], "1")
                self.assertNotIn("GITHUB_SHA", env)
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

    def watch(self, samples, free=60):
        with mock.patch.object(profiles, "memory", side_effect=samples), \
                mock.patch.object(profiles.shutil, "disk_usage", return_value=mock.Mock(free=free * 1024**3)):
            guard = profiles.Guard()
            for _ in samples[1:]:
                guard.look(Path("unused"), 35)
            return guard.seen()

    def test_a_warning_or_a_little_swapping_is_noted_and_goes_on(self):
        self.assertEqual(self.watch([(1, 10), (2, 10), (2, 14), (1, 14), (1, 15)]), [2, 5])

    def test_critical_memory_steady_swapping_or_a_low_disk_stops(self):
        for samples, free in [([(1, 10), (4, 10)], 60), ([(2, pages) for pages in range(6)], 60), ([(1, 10), (1, 10)], 34)]:
            with self.assertRaisesRegex(RuntimeError, "Stopping"):
                self.watch(samples, free)

    def test_failed_build_does_not_continue_to_the_runtime_check(self):
        with tempfile.TemporaryDirectory() as scratch, mock.patch.object(profiles, "Guard"), \
                mock.patch.object(profiles.sp, "Popen") as start:
            start.return_value.poll.return_value = 17
            start.return_value.returncode = 17
            with self.assertRaisesRegex(RuntimeError, "17"):
                profiles.build(Path(scratch), "pinned", "thin", 4, 2)
            self.assertEqual(start.call_count, 1)
