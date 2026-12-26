import test from 'node:test';
import assert from 'node:assert/strict';
import {layout} from '../dist/graph.js';
test('graph keeps shared inputs, parallel paths and joins',()=>{
  const {nodes,heights}=layout([
    {id:'a',op:'count',sources:['items']},{id:'b',op:'sum',sources:['items']},
    {id:'both',op:'bundle',sources:['a','b']}
  ]);
  assert.deepEqual(heights,[1,2,1]);
  assert.equal(nodes.get('both').column,2);
  assert.notEqual(nodes.get('a').row,nodes.get('b').row);
});
