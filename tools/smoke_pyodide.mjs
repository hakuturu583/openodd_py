// Installs the Pyodide wheel (`pyodide build`'s, in dist/) in Pyodide under Node and runs
// tools/pyodide_smoke.py in it. Given the JSON a native build printed for the same
// program, it fails unless Pyodide printed the same.
//
//   python tools/pyodide_smoke.py > native.json     # with a native build installed
//   PYODIDE_INDEX_URL=/path/to/pyodide/ node tools/smoke_pyodide.mjs [native.json]
//
// Needs the `pyodide` npm package of the version the wheel is built for
// (`npm install pyodide@314.0.8`) and `pyodide build` first. Without
// PYODIDE_INDEX_URL, Pyodide loads micropip from its CDN.

import { readdirSync, readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { dirname, join } from 'node:path';
import { isDeepStrictEqual } from 'node:util';
import { loadPyodide } from 'pyodide';

const root = join(dirname(fileURLToPath(import.meta.url)), '..');
const dist = join(root, 'dist');
const wheels = readdirSync(dist).filter((f) => /-pyemscripten_\w+_wasm32\.whl$/.test(f));
if (wheels.length !== 1) throw new Error(`expected one Pyodide wheel in dist, found ${wheels.length}`);
const py = await loadPyodide({ indexURL: process.env.PYODIDE_INDEX_URL });
await py.loadPackage('micropip');
py.FS.writeFile('/tmp/' + wheels[0], readFileSync(join(dist, wheels[0])));
py.FS.writeFile('/tmp/pyodide_smoke.py', readFileSync(join(root, 'tools/pyodide_smoke.py')));
let out = '';
py.setStdout({ batched: (line) => { out += line + '\n'; } });
await py.runPythonAsync(`
import micropip
await micropip.install("emfs:/tmp/${wheels[0]}", deps=False)
import runpy
runpy.run_path("/tmp/pyodide_smoke.py", run_name="__main__")
`);
const got = JSON.parse(out);
console.log(`pyodide smoke: openodd ${got.version}, ${got.cases.length} cases drawn`);
if (process.argv[2]) {
  const want = JSON.parse(readFileSync(process.argv[2], 'utf8'));
  if (!isDeepStrictEqual(got, want)) {
    console.error('Pyodide:', JSON.stringify(got, null, 1));
    console.error('native: ', JSON.stringify(want, null, 1));
    throw new Error('Pyodide and the native build disagree');
  }
  console.log('the same as the native build');
}
