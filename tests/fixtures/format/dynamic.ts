import { kept } from './static';
const mod = await import('./mod.js');
const { runThing, otherThing: renamed, withDefault = 1, nested: { deep }, ...rest } = await import('./thing.js');
const cjs = require('./cjs');
const { fromCjs } = require('./cjs');
const lazy = import('./lazy').then((m) => m.later);

export async function useThem() {
  const { inner } = await import('./inner');
  return inner() + runThing() + mod.member + cjs.call();
}

describe('things', () => {
  it('runs', async () => {
    const { kept, again } = await import('./later');
    const { runThing } = await import('./other');
    renamed();
    again();
    fromCjs(withDefault);
  });
});
