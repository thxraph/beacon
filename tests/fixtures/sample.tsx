import React, { useState } from "react";

type Props = { title: string; count?: number };

/** Shows a title and a counter. */
export const Header = ({ title, count = 0 }: Props) => {
  const [n, setN] = useState(count);
  return <h1 onClick={() => setN(n + 1)}>{title} {n}</h1>;
};

export class Store {
  private items: string[] = [];

  constructor(initial: string[]) {
    this.items = initial;
  }

  get count() {
    return this.items.length;
  }

  set first(value: string) {
    this.items[0] = value;
  }

  //
  // Appends one item.
  // Second comment line.
  add(item: string) {
    this.items.push(item);
  }
}

export default class {
  render() {
    return <Header title="x" />;
  }
}
