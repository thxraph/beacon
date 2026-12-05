import { Base, Priced } from './base';
import * as shop from './shop';
import { Widget } from 'widgets';
import Kit from 'kit';

/** No base: a member the class does not declare gives nothing. */
export class Plain {
  run() {
    return this.missing() + this.go();
  }
  go() {}
}

export class Cart extends Base<number> implements Priced {
  handler = () => this.fee();
  count = 0;
  total() {
    this.fee();
    this.handler();
    this.count;
    const size = this.size;
    this.#own();
    this?.tax();
    this.rate?.();
    this['quoted']();
    this[''];
    this['']();
    this.ship!();
    super[''];
    Cart['']();
    this.total();
    this.stat();
    super.total();
    const read = super.fee;
    return [size, read, Cart.make(), Cart.stat()];
  }
  async load() {
    const { Cart } = await import('./other');
    return [Cart, this.fee()];
  }
  #own() {}
  static stat() {}
  static build() {
    return this.make();
  }
  constructor(private pay: () => number, plain: number) {
    super(plain);
    this.pay();
    this.plain();
  }
}

export class Sized extends shop.Base {
  run() {
    return this.fee() + super.run();
  }
}

export class Component extends Widget {
  mount() {
    this.setState();
  }
}

export class Panel extends Kit.Panel {
  open() {
    this.show();
  }
}

export class Failure extends Error {
  show() {
    return this.message + this.describe();
  }
}

export class Mixed extends mixin(Base) {
  go() {
    return this.fee();
  }
}

export abstract class Shape extends Base {
  abstract area(): number;
  describe() {
    return this.area() + this.fee();
  }
}

class Local {
  shared() {}
  static kind() {}
}

class Child extends Local {
  run() {
    return this.shared() + this.absent() + super.shared() + super.absent();
  }
  static make() {
    return super.shared() + super.kind();
  }
}

class Grand extends Child {
  go() {
    return super.shared() + super.absent() + super.run();
  }
}

export const Expression = class extends Base {
  go() {
    return this.fee();
  }
};

export default class extends Base {
  go() {
    return this.fee();
  }
}
