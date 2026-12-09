// Decision 0082: scopes, namespace patterns and unused destructured names.
import { query } from './db';
import * as cartApi from './cart';
import { kept } from './static';

const { total, add: put } = cartApi;
const { loaded } = await import('./lazy');

export function routes() {
  const first = () => query();
  const filters = (query: unknown) => query;
  return [first, filters, total(), put()];
}

export function hoisted(on: boolean) {
  if (on) {
    var query = 1;
  }
  for (const total of [1]) {
    total;
  }
  return [query, total];
}

export async function open() {
  const shop = await import('./shop');
  const { size, close } = shop;
  type Pick<T> = T extends infer U ? U : never;
  return size();
}

// Audit 51: a `var` in `declare global` stays there; an index signature's key in it.
declare global {
  var query: unknown;
}

export class Bag {
  [query: string]: unknown;
  get() {
    return query();
  }
}
