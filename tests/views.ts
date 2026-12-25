// Pure template tests with a small DOM stub. No browser, network or layout engine.
import fs from 'node:fs';
import vm from 'node:vm';
import assert from 'node:assert/strict';
const state = JSON.parse(fs.readFileSync(0, 'utf8'));
const context = {
  document: {
    getElementById() {
      return {};
    },
    addEventListener() {},
  },
  window: { addEventListener() {} },
  ResizeObserver: class {},
  assert,
  sample: state,
};
const code = fs
  .readFileSync(import.meta.dirname + '/..' + '/dist/app.js', 'utf8')
  .replace('export {};', '')
  .replace(/refresh\(\);\s*$/, '');
vm.runInNewContext(
  code +
    `
state = sample;
const [waiting,ready] = state.runs;
for (const r of state.runs) {
  current = r.id;
  for (const view of [design,runs,files,decisions,versions]) {
    const html = view(r);
    assert.ok(html.length>150);
    assert.doesNotMatch(html,/<draft>|undefined|NaN/);
  }
  assert.equal(graphLinks(r).length,17);
}
assert.match(versions(), /Обучить из сессии CLI/);
const review = learningReview(state.preview);
assert.match(review,/3 MR/);
assert.match(review,/4 MR/);
assert.match(review,/Прошло, ч/);
assert.match(review,/реплика №2/);
assert.doesNotMatch(review,/undefined|NaN|synthetic-weekly-report/);
assert.match(design(ready),/6 ч/);
assert.match(files(ready),/Скачать задачу JSON/);
assert.match(decisions(),/Только сейчас/);
assert.match(decisions(),/&lt;draft&gt;/);
assert.equal(stepStatus(waiting,'X'),'waiting');
assert.equal(stepStatus(ready,'A'),'done');
`,
  context,
);
