import test from 'node:test';
import assert from 'node:assert/strict';
import {revisedVisibility} from '../src/part-visibility.ts';

test('isolation follows the instance through additions and reordering',()=>{
  assert.deepEqual(revisedVisibility(['a','b'],['c','b','a'],new Set(['a'])),new Set(['c','a']));
});

test('removing the isolated instance reveals the remaining parts',()=>{
  assert.deepEqual(revisedVisibility(['a','b'],['a'],new Set(['a'])),new Set());
});

test('ordinary filters drop deleted instances and leave new parts visible',()=>{
  assert.deepEqual(revisedVisibility(['a','b','c','d'],['b','c','d','e'],new Set(['a','b'])),new Set(['b']));
  assert.deepEqual(revisedVisibility(['a'],['a','b'],new Set()),new Set());
});
