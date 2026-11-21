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

export class Shadow extends Local {
  a() {}
  async b() {
    const { Shadow } = await import('./other');
    return [Shadow, this.a()];
  }
  async c() {
    const { Local } = await import('./other');
    return [Local, super.shared()];
  }
}

export class Kinds extends Local {
  static s() {
    return [this.inst(), this.stat(), super.shared()];
  }
  inst() {
    return [this.stat(), this.other(), Kinds.inst()];
  }
  other() {
    return Kinds.stat();
  }
  static stat() {}
  static field = this.stat() ?? this.inst();
  instField = this.other() ?? this.stat();
  static {
    this.stat();
    this.inst();
  }
}

export class Decorated {
  @dec(this.a) b() {}
  a() {}
  [this.a]() {}
  @dec(this.a) field = 1;
  m(@dec(this.a) p: number) {
    return { [this.a()]: p };
  }
}
