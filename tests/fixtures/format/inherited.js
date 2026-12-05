import { Base } from './base.js';
const { Helper } = require('./helper');

export class Cart extends Base {
  handler = () => this.fee();
  total() {
    return this.fee() + this.handler() + super.total();
  }
}

class Tool extends Helper {
  use() {
    return this.run();
  }
}

class Alone {
  use() {
    return this.run();
  }
}

module.exports = { Tool, Alone };
