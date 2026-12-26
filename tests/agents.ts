// Exercise the event handlers with a minimal DOM and the live loopback test API.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import vm from 'node:vm';
import http from 'node:http';
import { Blob } from 'node:buffer';
import { TextDecoder } from 'node:util';
import * as graphs from '../dist/graph.js';
const html = fs.readFileSync(import.meta.dirname + '/..' + '/web/agents.html', 'utf8');
const element = () => ({
  children: [],
  value: '',
  setAttribute() {},
  append(...items) {
    this.children.push(...items);
  },
  replaceChildren() {
    this.children = [];
  },
});
const dom = Object.fromEntries([...html.matchAll(/ id="(\w+)"/g)].map((m) => [m[1], element()]));
const studio = element();
const context = {
  ...graphs, graph() {},
  TextDecoder,
  document: {
    getElementById(id) {
      assert.ok(dom[id], id);
      return dom[id];
    },
    querySelector() {
      return studio;
    },
    createElement: element,
  },
  fetch(path, opts = {}) {
    return new Promise((resolve, reject) => {
      const headers = { ...opts.headers };
      if (opts.body) headers['Content-Length'] = Buffer.byteLength(opts.body);
      const req = http.request(
        { host: '127.0.0.1', port: process.argv[2], path, headers, method: opts.method || 'GET' },
        (res) => {
          let data = '';
          res.setEncoding('utf8');
          res.on('data', (chunk) => (data += chunk));
          res.on('end', () => resolve({ ok: res.statusCode === 200, json: () => JSON.parse(data) }));
        },
      );
      req.on('error', reject);
      req.end(opts.body);
    });
  },
};
const file = (kind) =>
  fs.readFileSync(import.meta.dirname + '/..' + '/examples/agents/tickets-' + kind + '.json', 'utf8');
async function click(id) {
  await dom[id].onclick();
  assert.notEqual(dom.status.className, 'danger', dom.status.textContent);
}
(async () => {
  await vm.runInNewContext(
    fs.readFileSync(import.meta.dirname + '/..' + '/dist/agents.js', 'utf8').replace('export {};', '').replace(/^import .*from '.\/graph.js';/m,''),
    context,
  );
  if (process.argv[3] === 'history') {
    await dom.preview.onclick();
    assert.match(dom.status.textContent, /выберите сессию/);
    await click('loadHistory');
    assert.equal(dom.sessions.children.length, 1);
    await dom.sessions.children[0].onclick();
    await dom.turnList.children[0].onclick();
    assert.equal(dom.turns.value, '1:1');
    await click('preview');
    assert.match(dom.name.value, /^agent-\d+$/);
    assert.deepEqual(JSON.parse(dom.selection.textContent), [{turn:1,owner:'Count items',tools:[]}]);
    dom.session.files = [new Blob([file('session')])];
    dom.session.oninput();
    assert.equal(dom.turns.value, '');
    assert.equal(dom.chosen.hidden, true);
    assert.equal(dom.review.hidden, true);
    await click('preview');
    assert.deepEqual(JSON.parse(dom.selection.textContent).map(row=>row.turn), [1,2]);
    return;
  }
  if (process.argv[3] === 'semantic') {
    dom.session.files = [new Blob([fs.readFileSync(import.meta.dirname + '/../examples/agents/meeting-session.json')])];
    await click('preview');
    await click('send');
    assert.equal(dom.semantic.checked, false);
    dom.allow.checked = true;
    dom.semantic.checked = true;
    dom.semantic.onchange();
    assert.equal(dom.allow.checked, false);
    assert.match(dom.target.textContent, /всех входных полей/);
    dom.allow.checked = true;
    await click('run');
    assert.match(dom.assessment.children[0].children[1].textContent, /до пятницы/);
    dom.suite.value = JSON.stringify({cases:[{
      inputs:{title:'Итоги',notes:'Обсудили макет'},
      text:{all:['макет'],any:['Обсудили','локальная проверка'],review:false}
    }]});
    dom.suite.oninput();
    dom.verifyAllow.checked = true;
    await dom.verify.onclick();
    assert.match(dom.status.textContent, /Выпуск заблокирован/);
    assert.equal(dom.publish.hidden, true);
    assert.match(dom.comparisons.children[0].children[1].children[1].children[2].textContent, /Срок/);
    dom.verifyAllow.checked = true;
    dom.requirements.value = 'Срок до пятницы согласован';
    dom.requirements.oninput();
    assert.equal(dom.verifyAllow.checked, false);
    dom.verifyAllow.checked = true;
    await click('verify');
    assert.equal(dom.manual.hidden, false);
    assert.equal(dom.publish.hidden, false);
    dom.reviewed.checked = true;
    dom.requirements.value = '';
    dom.requirements.oninput();
    assert.equal(dom.publish.hidden, true);
    assert.equal(dom.reviewed.checked, false);
    return;
  }
  if (process.argv[3] === 'lifecycle') {
    dom.session.files = [new Blob([fs.readFileSync(import.meta.dirname + '/../examples/agents/meeting-session.json')])];
    await click('preview');
    await click('send');
    const change = (field, value) => {
      field.value = value;
      field.oninput();
    };
    const notes = () => dom.inputForm.children.find(label => label.textContent === 'notes').children[0];
    change(notes(), 'Обсудили макет');
    dom.allow.checked = true;
    await click('run');
    assert.match(dom.timing.textContent, /Пробный запуск №\d+/);
    await dom.verify.onclick();
    assert.match(dom.status.textContent, /Задайте контрольный пример/);
    await click('makeCase');
    dom.caseMode.value = 'text';
    dom.caseMode.onchange();
    dom.caseConfirmed.checked = true;
    await dom.useCase.onclick();
    assert.match(dom.status.textContent, /Измените входные данные/);
    change(dom.caseInputs.children.find(label => label.textContent === 'notes').children[0], 'Вопрос о дате оставили открытым');
    dom.caseConfirmed.checked = true;
    await dom.useCase.onclick();
    assert.match(dom.status.textContent, /обязательную фразу/);
    change(dom.caseAll, ' Дата \n\n');
    change(dom.caseAny, 'открыта\nнеизвестна');
    assert.equal(dom.caseConfirmed.checked, false);
    dom.caseConfirmed.checked = true;
    await click('useCase');
    assert.deepEqual(JSON.parse(dom.suite.value).cases[0].text,
      {all:['Дата'], any:['открыта','неизвестна'], review:true});
    dom.allow.checked = true;
    await dom.verify.onclick();
    assert.match(dom.status.textContent, /передачу контрольных входов/);
    dom.verifyAllow.checked = true;
    dom.repairAllow.checked = true;
    dom.suite.oninput();
    assert.equal(dom.verifyAllow.checked, false);
    assert.equal(dom.repairAllow.checked, false);
    dom.verifyAllow.checked = true;
    await dom.verify.onclick();
    assert.match(dom.status.textContent, /расхождения/);
    assert.equal(dom.publish.hidden, true);
    assert.equal(dom.verifyAllow.checked, false);
    dom.verifyAllow.checked = true;
    await click('verify');
    assert.equal(dom.manual.hidden, false);
    assert.equal(dom.publish.hidden, false);
    await dom.publish.onclick();
    assert.match(dom.status.textContent, /ручную проверку/);
    dom.reviewed.checked = true;
    await click('publish');
    assert.equal(dom.verification.hidden, true);
    const runs = new Set();
    for (const note of ['Выбрали обложку', 'Одобрили тираж']) {
      await dom.versions.children[0].onclick();
      assert.equal(dom.run.textContent, 'Запустить v1');
      change(notes(), note);
      assert.equal(dom.allow.checked, false);
      dom.allow.checked = true;
      await click('run');
      assert.ok(JSON.parse(dom.output.textContent).endsWith(note));
      runs.add(dom.timing.textContent.match(/Запуск v1 №(\d+)/)[1]);
    }
    assert.equal(runs.size, 2);
    return;
  }
  dom.answer.value='Count rows';
  await click('say');
  dom.answer.value='Array of items';
  await click('preview');
  assert.match(dom.selection.textContent,/Count rows/);
  assert.match(dom.selection.textContent,/Array of items/);
  await click('new');
  dom.name.value = 'urgent';
  dom.session.files = [new Blob([file('session')])];
  await click('preview');
  assert.equal(dom.review.hidden, false);
  assert.doesNotMatch(dom.selection.textContent, /North/);
  if (process.argv[3] === 'repair') {
    assert.match(dom.provider.textContent, /До 3 запросов/);
    await click('send');
    assert.match(dom.status.textContent, /исправила план.*2/);
  } else {
    dom.response.files = [new Blob([file('plan')])];
    await click('import');
  }
  assert.equal(dom.steps.children.length, 4);
  assert.equal(dom.messages.textContent, '');
  await click('run');
  assert.equal(dom.publish.hidden, true);
  await click('makeCase');
  await dom.useCase.onclick();
  assert.match(dom.status.textContent,/Проверьте эталон/);
  const confirmation=dom.caseConfirmed;
  confirmation.checked=true;
  await dom.useCase.onclick();
  assert.match(dom.status.textContent,/Измените входные данные/);
  const input=dom.caseInputs.children[0].children[1].children[1].children[0];
  input.value='changed';
  input.oninput();
  assert.equal(confirmation.checked,false);
  confirmation.checked=true;
  await click('useCase');
  assert.match(dom.suite.value,/changed/);
  dom.suite.value = file('checks').replace('"total":3', '"total":0,"total":3');
  await dom.verify.onclick();
  assert.equal(dom.status.className, 'danger');
  assert.equal(dom.publish.hidden, true);
  dom.suite.value = file('checks');
  await click('verify');
  assert.equal(dom.publish.hidden, false);
  assert.equal(dom.comparisons.children[0].children.length, 3);
  await click('makeCase');
  assert.equal(dom.publish.hidden, true);
  const edited = dom.caseInputs.children[0].children[1].children[1].children[0];
  edited.value='edited';
  edited.oninput();
  await dom.verify.onclick();
  assert.match(dom.status.textContent, /отмените редактирование/);
  await click('cancelCase');
  assert.equal(dom.suite.value, file('checks'));
  dom.suite.oninput();
  assert.equal(dom.publish.hidden, true);
  await click('verify');
  // Another client starts a trial that fails after this tab received approval.
  const id = JSON.parse(dom.plan.textContent).id;
  const failed = await context.fetch('/api/agents/' + id + '/trial', {
    method: 'POST', headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ inputs: { tickets: false } }),
  });
  assert.equal(failed.ok, false);
  await dom.publish.onclick();
  assert.equal(dom.status.className, 'danger');
  assert.equal(dom.publish.hidden, true);
  await dom.versions.children[0].onclick();
  assert.match(dom.status.textContent, /Последняя проба завершилась ошибкой/);
  dom.inputs.value = file('input');
  dom.inputs.oninput();
  assert.equal(dom.publish.hidden, true);
  dom.suite.value = file('checks').replace('"total":3', '"total":0');
  await dom.verify.onclick();
  assert.equal(dom.publish.hidden, true);
  assert.equal(dom.comparisons.children[0].children[1].className, 'failed');
  dom.suite.value = file('checks');
  await click('verify');
  await click('publish');
  assert.match(dom.run.textContent, /v1/);
  dom.inputs.value = file('input');
  dom.inputs.oninput();
  await click('run');
  assert.equal(JSON.parse(dom.output.textContent).total, 3);
  await click('goalTemplate');
  const spec = JSON.parse(dom.goalSpec.value);
  spec.check = { expected: JSON.parse(dom.output.textContent) };
  spec.mode = 'ask';
  spec.sources[0].priority = 2;
  dom.goalSpec.value = JSON.stringify(spec);
  dom.goalKey.value = 'shift-test';
  await click('goalStart');
  assert.equal(dom.goalChoices.children.length, 3);
  await dom.goalChoices.children[1].onclick();
  assert.equal(JSON.parse(dom.goalResult.textContent).result.total, 3);
  await click('goalHistory');
  await dom.recentGoals.children[0].onclick();
  assert.match(dom.goalState.textContent, /проверен/);
  assert.equal(dom.goalChoices.children.length, 0);
  const completed = JSON.parse(dom.goalResult.textContent);
  await click('goalStart');
  assert.equal(JSON.parse(dom.goalResult.textContent).id, completed.id);
  dom.goalKey.value = 'new-shift';
  await click('goalQueue');
  assert.match(dom.goalState.textContent, /очереди/);
  assert.notEqual(JSON.parse(dom.goalResult.textContent).id, completed.id);
  async function control(label) {
    const button = [...dom.goalControl.children, ...dom.goalRules.children.flatMap(row => [row, ...row.children])]
      .find(node => node.textContent === label);
    assert.ok(button, label);
    await button.onclick();
    assert.notEqual(dom.status.className, 'danger', dom.status.textContent);
  }
  dom.goalKey.value = 'rule-test';
  await click('goalStart');
  await control('Предложить всегда выбирать backup');
  assert.equal(dom.goalChoices.children.length, 3);
  await dom.goalChoices.children[1].onclick();
  await control('Принять для будущих запусков');
  dom.goalKey.value = 'with-rule';
  await click('goalStart');
  assert.equal(JSON.parse(dom.goalResult.textContent).result.total, 3);
  assert.ok(dom.goalLog.children.some(row => row.textContent.includes('Правило владельца')));
  await control('Открыть решение о правиле');
  await control('Вернуть предыдущее правило');
  dom.goalKey.value = 'after-rollback';
  await click('goalStart');
  assert.equal(dom.goalChoices.children.length, 3);
  await control('Остановить запуск');
  assert.equal(dom.goalChoices.children.length, 0);
  assert.match(dom.goalState.textContent, /Остановлено по запросу/);
  dom.triggerId.value = 'friday';
  dom.triggerKind.value = 'schedule';
  dom.triggerTime.value = '09:00';
  dom.triggerZone.value = 'Europe/Moscow';
  dom.triggerDay.value = '5';
  dom.triggerCatch.value = 'latest';
  dom.triggerPeriod.value = 'fixed';
  await click('triggerAdd');
  await click('triggerList');
  const firstTrigger = () => dom.triggers.children[0];
  assert.match(firstTrigger().textContent, /Пт 09:00 Europe\/Moscow/);
  await firstTrigger().children[1].onclick();
  assert.match(firstTrigger().textContent, /На паузе/);
  await firstTrigger().children[1].onclick();
  assert.match(firstTrigger().textContent, /Активен/);
  assert.match(dom.triggerEvents.textContent, /Событий пока нет/);
  dom.triggerKind.value = 'artifact';
  dom.triggerKind.onchange();
  assert.ok(dom.scheduleInputs.hidden && !dom.artifactInputs.hidden);
  dom.triggerId.value = 'queue';
  dom.artifactName.value = 'inbox';
  dom.artifactSource.value = 'primary';
  spec.sources[0].priority = 1;
  dom.goalSpec.value = JSON.stringify(spec);
  await click('triggerAdd');
  dom.artifactFile.files = [new Blob([JSON.stringify({name: 'inbox', version: 'v1', snapshot: spec.sources[1].snapshot})])];
  await click('artifactPublish');
  await firstTrigger().children[0].onclick();
  assert.match(dom.triggerEvents.children[0].textContent, /v1/);
  await dom.triggerEvents.children[0].children[0].onclick();
  assert.match(dom.goalState.textContent, /queue · 2026-W51/);
  assert.equal(dom.history.children.length, 2);
  await click('new');
  dom.session.files = [new Blob([file('session')])];
  dom.name.value = 'urgent';
  await click('preview');
  dom.response.files = [new Blob([file('plan')])];
  await click('import');
  dom.suite.value = file('checks');
  await click('verify');
  await click('publish');
  assert.match(dom.run.textContent, /v2/);
  await dom.history.children[2].onclick();
  assert.match(dom.verifyTitle.textContent, /откатом/);
  dom.suite.value = file('checks');
  await click('verify');
  await click('publish');
  assert.match(dom.run.textContent, /v3/);
  assert.match(dom.history.children[1].textContent, /Откат/);
  assert.equal(dom.publish.hidden, true);
})().catch((err) => {
  console.error(err);
  process.exitCode = 1;
});
