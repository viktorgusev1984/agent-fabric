import test from 'node:test';
import assert from 'node:assert/strict';
import { pausedRecommendation } from '../dist/timeline.js';

// Обзор «Все фабрики» передаёт обычные задачи в jobs, а фоновые улучшения
// держит отдельно; pausedRecommendation видит только обычные задачи.
const job = (id: string, title: string, state: string) => ({ id, title, state });
const team = (title: string, jobs: ReturnType<typeof job>[]) => ({ title, jobs });

test('первый paused выбирается в порядке команд, затем задач', () => {
  const teams = [
    team('Фабрика A', [job('a1', 'Задача 1', 'done'), job('a2', 'Задача 2', 'paused'), job('a3', 'Задача 3', 'paused')]),
    team('Фабрика B', [job('b1', 'Задача 4', 'paused')]),
  ];
  const r = pausedRecommendation(teams);
  assert.ok(r);
  // Первый тест проверяет только фактические данные выбранной задачи и её
  // фабрики; дословный текст объяснения здесь не закрепляется.
  assert.equal(r.jobId, 'a2');
  assert.equal(r.teamTitle, 'Фабрика A');
  assert.equal(r.jobTitle, 'Задача 2');
});

test('команда без пауз пропускается, берётся первый paused следующей команды', () => {
  const teams = [
    team('Фабрика A', [job('a1', 'Задача 1', 'merged')]),
    team('Фабрика B', [job('b1', 'Задача 2', 'develop'), job('b2', 'Задача 3', 'paused'), job('b3', 'Задача 4', 'paused')]),
  ];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'b2');
  assert.equal(r?.teamTitle, 'Фабрика B');
  assert.equal(r?.jobTitle, 'Задача 3');
});

test('задачи в других состояниях не участвуют в выборе', () => {
  const states = ['ready', 'skipped', 'stopped', 'plan', 'develop', 'check', 'test', 'critic', 'publish', 'merge', 'done'];
  const teams = [team('Фабрика', [
    ...states.map((s, i) => job('s' + i, 'Задача ' + s, s)),
    job('p', 'На паузе', 'paused'),
  ])];
  const r = pausedRecommendation(teams);
  assert.equal(r?.jobId, 'p');
});

test('результат содержит четыре строковых поля и русское объяснение', () => {
  const r = pausedRecommendation([team('Фабрика', [job('x', 'Задача', 'paused')])]);
  assert.ok(r);
  for (const key of ['jobId', 'teamTitle', 'jobTitle', 'reason'] as const) {
    assert.equal(typeof r[key], 'string');
  }
  assert.ok(r.reason.length > 0);
  // Смысл объяснения проверяется без привязки к регистру и дословной
  // формулировке: названа пауза, предложено проверить причину и решить,
  // как продолжить работу.
  assert.match(r.reason, /пауз/i);
  assert.match(r.reason, /причин/i);
  assert.match(r.reason, /продолжить/i);
  // Объяснение не обещает автоматического возобновления задачи.
  assert.doesNotMatch(r.reason, /автомат/i);
});

test('undefined при пустом списке команд', () => {
  assert.equal(pausedRecommendation([]), undefined);
});

test('undefined при пустых jobs', () => {
  assert.equal(pausedRecommendation([team('Фабрика', [])]), undefined);
});

test('undefined, если paused нет среди обычных задач', () => {
  const teams = [
    team('Фабрика A', [job('a1', 'Задача 1', 'done')]),
    team('Фабрика B', [job('b1', 'Задача 2', 'running')]),
  ];
  assert.equal(pausedRecommendation(teams), undefined);
});

test('undefined, если пауза только у фонового улучшения вне jobs', () => {
  // Команда приносит фоновые улучшения отдельным полем; функция видит только
  // обычные задачи из jobs, поэтому пауза улучшения в выбор не попадает.
  const improvements = [job('imp1', 'Улучшение в фоне', 'paused')];
  const teams = [{ ...team('Фабрика', [job('a1', 'Задача 1', 'done')]), improvements }];
  assert.equal(pausedRecommendation(teams), undefined);
  assert.equal(improvements[0].state, 'paused');
});

test('входные данные не изменяются, повторный вызов даёт эквивалентный результат', () => {
  const teams = [
    team('Фабрика A', [job('a1', 'Задача 1', 'paused'), job('a2', 'Задача 2', 'done')]),
    team('Фабрика B', []),
  ];
  const snapshot = structuredClone(teams);
  const first = pausedRecommendation(teams);
  const second = pausedRecommendation(teams);
  assert.deepEqual(teams, snapshot);
  assert.deepEqual(second, first);
});