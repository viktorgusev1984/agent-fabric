// Exercise the event handlers with a minimal DOM and the live loopback test API.
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const http = require('node:http');
const {Blob} = require('node:buffer');
const {TextDecoder} = require('node:util');
const html = fs.readFileSync(__dirname + '/web/agents.html', 'utf8');
const element = () => ({
  children: [], value: '', setAttribute() {},
  append(item) { this.children.push(item); },
  replaceChildren() { this.children = []; }
});
const dom = Object.fromEntries([...html.matchAll(/ id="(\w+)"/g)].map(m => [m[1], element()]));
const studio = element();
const context = {
  TextDecoder,
  document: {
    getElementById(id) { assert.ok(dom[id], id); return dom[id]; },
    querySelector() { return studio; },
    createElement: element
  },
  fetch(path, opts = {}) {
    return new Promise((resolve, reject) => {
      const headers = {...opts.headers};
      if (opts.body) headers['Content-Length'] = Buffer.byteLength(opts.body);
      const req = http.request({host:'127.0.0.1', port:process.argv[2], path,
        headers, method:opts.method || 'GET'}, res => {
        let data = '';
        res.setEncoding('utf8');
        res.on('data', chunk => data += chunk);
        res.on('end', () => resolve({ok:res.statusCode === 200, json:() => JSON.parse(data)}));
      });
      req.on('error', reject);
      req.end(opts.body);
    });
  }
};
const file = kind => fs.readFileSync(__dirname + '/examples/agents/tickets-' + kind + '.json', 'utf8');
async function click(id) {
  await dom[id].onclick();
  assert.notEqual(dom.status.className, 'danger', dom.status.textContent);
}
(async () => {
  await vm.runInNewContext(fs.readFileSync(__dirname + '/web/agents.js', 'utf8'), context);
  dom.name.value = 'urgent';
  dom.session.files = [new Blob([file('session')])];
  await click('preview');
  assert.equal(dom.review.hidden,false);
  assert.doesNotMatch(dom.selection.textContent,/North/);
  dom.response.files = [new Blob([file('plan')])];
  await click('import');
  assert.equal(dom.steps.children.length,4);
  assert.equal(dom.messages.textContent,'');
  await click('run');
  assert.equal(dom.publish.hidden,false);
  dom.inputs.value = file('input');
  dom.inputs.oninput();
  assert.equal(dom.publish.hidden,true);
  await click('run');
  await click('publish');
  assert.match(dom.run.textContent,/v1/);
  dom.inputs.value = file('input');
  dom.inputs.oninput();
  await click('run');
  assert.equal(JSON.parse(dom.output.textContent).total,3);
  assert.equal(dom.publish.hidden,true);
})().catch(err => { console.error(err); process.exitCode = 1; });
