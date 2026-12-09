// Loads the wasm-bindgen output of the host-web test binary and lets the
// driver run a named subset of its tests: `window.hostWebTests.run(filter,
// includeIgnored)` resolves to `{ passed, output }`. The module name is
// filled in by run_in_browser.mjs.
import init, {
  WasmBindgenTestContext as Context,
  __wbgtest_console_debug,
  __wbgtest_console_log,
  __wbgtest_console_info,
  __wbgtest_console_warn,
  __wbgtest_console_error,
} from "./__MODULE__.js";

const wasm = await init({ module_or_path: "./__MODULE___bg.wasm" });

// Export names are `__wbgt_<modifiers>_<crate>::<path>`; the name after the
// first `::` is the test's path, as cargo prints it.
const tests = Object.keys(wasm)
  .filter(name => name.startsWith("__wbgt_") && name.includes("::"))
  .map(name => ({ export: name, path: name.slice(name.indexOf("::") + 2) }));

window.hostWebTests = {
  names: () => tests.map(test => test.path),
  async run(filter, includeIgnored) {
    const selected = tests.filter(test => test.path.includes(filter));
    const output = document.getElementById("output");
    output.textContent = "";
    const cx = new Context(false);
    window.on_console_debug = __wbgtest_console_debug;
    window.on_console_log = __wbgtest_console_log;
    window.on_console_info = __wbgtest_console_info;
    window.on_console_warn = __wbgtest_console_warn;
    window.on_console_error = __wbgtest_console_error;
    cx.include_ignored(includeIgnored);
    cx.filtered_count(tests.length - selected.length);
    const passed = await cx.run(selected.map(test => wasm[test.export]));
    return { passed, selected: selected.length, output: output.textContent };
  },
};
document.getElementById("output").textContent = "ready\n";
