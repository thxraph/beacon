import { readFile } from "node:fs/promises";
import type { Config } from './config';

/**
 * Loads the settings file.
 * Second line is ignored.
 */
export async function loadSettings(path: string): Promise<Config> {
  return JSON.parse(await readFile(path, "utf8"));
}

// Counts upward forever.
function* counter(start = 0) {
  while (true) yield start++;
}

function plain(a: number, b: number) {
  return a + b;
}

export const double = (n: number): number => n * 2;

const legacy = function (x: string) {
  return x.trim();
};

export const fetchAll = async (urls: string[]) => {
  return Promise.all(urls.map((u) => fetch(u)));
};

/** Maximum retry count. */
export const MAX_RETRIES = 3;
let mutableCounter = 0, second = "two";
var oldStyle = true;
const { left, right } = { left: 1, right: 2 };

export class Repository<T> extends Base implements Store {
  private items: T[] = [];

  constructor(private readonly name: string) {
    super();
  }

  /** Returns the size. */
  get size(): number {
    return this.items.length;
  }

  set label(value: string) {
    this.name2 = value;
  }

  async add(item: T): Promise<void> {
    this.items.push(item);
  }

  static create<T>(): Repository<T> {
    return new Repository<T>("default");
  }
}

export interface Settings {
  verbose: boolean;
  level: number;
}

type Handler = (event: string, payload: unknown) => void;

export enum Color {
  Red,
  Green,
}

export function veryLongFunctionNameThatGoesOnAndOn(firstParameterWithLongName: string, secondParameterWithLongName: number, thirdParameterWithLongName: boolean, fourthParameterWithLongName: Record<string, unknown>): void {
  return;
}

export default function () {
  return "anonymous";
}
