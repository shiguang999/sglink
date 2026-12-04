/**
 * 跨平台事件发射器（协议 §0）。
 *
 * `node:events` 在浏览器不存在，而会话层必须能同时跑在 Node 与浏览器里。
 * 这里实现一个最小但类型安全的发射器，行为与 Node 的 EventEmitter 兼容
 * （`on` / `once` / `off` / `removeAllListeners` / `emit` / `listenerCount`）。
 *
 * 类型约束用 `E extends Record<keyof E, unknown[]>` 而不是
 * `Record<string, unknown[]>`：后者要求索引签名，而
 * `interface SessionEvents { close: [string] }` 这类接口没有索引签名，
 * 无法满足——但正是我们希望支持的形式。前者只要求"每个已有键的值是数组"。
 */

/** 事件表的形状约束：每个事件名映射到它的参数元组。 */
export type EventMap = Record<PropertyKey, unknown[]>;

/** 取出某个事件的参数元组。 */
export type EventArgs<E, K extends keyof E> = E[K] extends unknown[] ? E[K] : never;

/**
 * 类型安全的事件发射器。
 */
export class Emitter<E extends Record<keyof E, unknown[]>> {
  private readonly handlers = new Map<keyof E, Set<(...args: never[]) => void>>();

  /** 注册监听。 */
  on<K extends keyof E>(event: K, listener: (...args: EventArgs<E, K>) => void): this {
    let set = this.handlers.get(event);
    if (set === undefined) {
      set = new Set();
      this.handlers.set(event, set);
    }
    set.add(listener as unknown as (...args: never[]) => void);
    return this;
  }

  /** 注册一次性监听。 */
  once<K extends keyof E>(event: K, listener: (...args: EventArgs<E, K>) => void): this {
    const wrapped = (...args: EventArgs<E, K>): void => {
      this.off(event, wrapped);
      listener(...args);
    };
    return this.on(event, wrapped);
  }

  /** 移除监听；不传 listener 时移除该事件全部监听。 */
  off<K extends keyof E>(event: K, listener?: (...args: EventArgs<E, K>) => void): this {
    if (listener === undefined) {
      this.handlers.delete(event);
      return this;
    }
    this.handlers.get(event)?.delete(listener as unknown as (...args: never[]) => void);
    return this;
  }

  /** 移除某个事件的全部监听；不传事件名时移除全部。 */
  removeAllListeners(event?: keyof E): this {
    if (event === undefined) this.handlers.clear();
    else this.handlers.delete(event);
    return this;
  }

  /** 触发事件。监听器抛出的异常会被捕获并忽略，避免一个坏监听器毁掉整条连接。 */
  emit<K extends keyof E>(event: K, ...args: EventArgs<E, K>): boolean {
    const set = this.handlers.get(event);
    if (set === undefined || set.size === 0) return false;
    // 复制一份，允许监听器在回调里修改监听表
    for (const listener of [...set]) {
      try {
        (listener as unknown as (...a: EventArgs<E, K>) => void)(...args);
      } catch {
        // 监听器异常不应传播到协议层
      }
    }
    return true;
  }

  /** 某事件的监听器数量。 */
  listenerCount(event: keyof E): number {
    return this.handlers.get(event)?.size ?? 0;
  }
}
