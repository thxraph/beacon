import { Base } from './base';
import * as ns from './ns';

export function restartReason(n: number) {
  return n;
}

export class Turns extends Base {
  label = this.describe();
  handle(x: number) {
    this.restartReason(x);
    const read = this.describe;
    this?.optional();
    this.optional?.();
    this['quoted']();
    this[x]();
    this.missing();
    this.label;
    this.#secret();
    super.start();
    restartReason(x);
    const arrow = () => this.later();
    function inner() {
      return this.describe();
    }
    const Nested = class {
      go() {
        return this.describe();
      }
    };
    const object = {
      m() {
        return this.describe();
      },
    };
    return [read, arrow, inner, Nested, object];
  }
  restartReason(x: number) {
    return this.restartReason(x - 1);
  }
  describe() {
    return 'turns';
  }
  optional() {}
  quoted() {}
  later() {}
  #secret() {}
  get size() {
    return this.describe();
  }
  set size(v: number) {
    this.optional();
  }
  static create() {
    return this.make();
  }
  static make() {
    return Turns.create() ?? Turns.absent();
  }
}

class Local {
  shared() {}
}

class Child extends Local {
  run() {
    super.shared();
    super.absent();
    return ns.make();
  }
}

class FromNamespace extends ns.Thing {
  run() {
    return super.run();
  }
}

export default class {
  first() {
    return this.second();
  }
  second() {}
}
