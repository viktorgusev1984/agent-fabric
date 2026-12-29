import test from 'node:test';
import assert from 'node:assert/strict';
import {ruleDetails} from '../dist/timeline.js';

test('a pinned recommendation keeps its own scope, cases and reversal across team updates',()=>{
  const job={id:'123',team:'one',project:'shop',adaptation:{
    experience:{learned:['src/a']},rule_origin:{scope:'key',revision:'abc',evaluation:2,sources:['old']}
  }};
  assert.equal(ruleDetails({...job,adaptation:{}}),undefined);
  const auto=ruleDetails(job)!;
  assert.match(auto.version,/abc/);
  assert.match(auto.scope,/shop/);
  assert.deepEqual(auto.sources,['old']);
  assert.deepEqual(auto.paths,['src/a']);
  assert.equal(auto.cancel,'fabric factory-learning 123 pause --rev N');
  const manual=ruleDetails({...job,adaptation:{...job.adaptation,learning_version:7}})!;
  assert.match(manual.version,/7.*№2/);
  assert.equal(manual.cancel,'fabric factory-learning 123 rollback 0 --rev N');
});
