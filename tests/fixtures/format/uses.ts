import def from './def';
import { a, b as c } from './ab';
import * as ns from './ns';
import type { Shape } from './types';
import fs = require('fs');
const lazy = require('./lazy');

export { a as aa } from './re';
export * from './star';
export * as nsx from './nsx';
export { c as cc, local as localOut };

const local = def;

a();

export function helper(x: Shape): ns.Kind {
  return c(x) + local + ns.make(x).value;
}

export function shadow(a: number) {
  const c = 2;
  try {
    for (const def of [1]) {
      return a + c + def;
    }
  } catch (Shape) {
    return ns;
  }
}

export class Box<T> extends Base implements ns.Sized {
  size = local;
  open(input: T): Shape {
    return { a, helper } as Shape;
  }
  static make() {
    return new Box();
  }
}

export default Box;
