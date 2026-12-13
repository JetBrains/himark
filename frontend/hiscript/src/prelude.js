// The `himark` object a script receives (docs/scripting-api.md).
//
// The engine gives this file one asynchronous function,
// `__call(name, json, valueId?) -> Promise`, and synchronous functions
// that read the Rust values a call returned. Everything below is
// built on them. A script cannot reach either: the globals are
// removed before the module runs.
(() => {
  const takeGlobal = (name) => {
    const taken = globalThis[name];
    delete globalThis[name];
    return taken;
  };
  const callNative = takeGlobal("__call");
  const logNative = takeGlobal("__log");
  const env = JSON.parse(takeGlobal("__env"));
  const native = {
    keys: takeGlobal("__keys"),
    get: takeGlobal("__get"),
    len: takeGlobal("__len"),
    at: takeGlobal("__at"),
    measure: takeGlobal("__measure"),
    read: takeGlobal("__read"),
    find: takeGlobal("__find"),
  };
  const releaseNative = takeGlobal("__release");

  // Maps each proxy to the id of its Rust value. The Rust value is
  // released when the proxy is garbage-collected.
  const ids = new WeakMap();
  const registry = new FinalizationRegistry(releaseNative);
  const track = (object, id) => {
    ids.set(object, id);
    registry.register(object, id);
    return object;
  };

  const readOnly = () => {
    throw new TypeError("a snapshot is read-only");
  };
  const readOnlyTraps = {
    set: readOnly,
    defineProperty: readOnly,
    deleteProperty: readOnly,
    setPrototypeOf: readOnly,
    preventExtensions: readOnly,
  };

  // A value as the engine encodes it: `[0, json]` is a copy, `[1, id]`
  // a record or a list that stays in Rust, `[2, id]` a text.
  const decode = (encoded) => {
    if (encoded === undefined) return undefined;
    const [tag, payload] = encoded;
    if (tag === 0) return JSON.parse(payload);
    if (tag === 2) return new TextModel(payload);
    const length = native.len(payload);
    return length < 0 ? record(payload) : list(payload, length);
  };

  // A record of the client's state. Reading a field reads it from
  // the Rust value; a field read once is cached.
  const record = (id) => {
    const read = (fields, key) => {
      // `then` is asked of every awaited value; no record has one.
      if (typeof key !== "string" || key === "then") return undefined;
      if (!(key in fields)) {
        const value = decode(native.get(id, key));
        if (value === undefined) return undefined;
        fields[key] = value;
      }
      return fields[key];
    };
    return track(
      new Proxy(
        {},
        {
          ...readOnlyTraps,
          get: read,
          has: (fields, key) => read(fields, key) !== undefined,
          ownKeys: () => native.keys(id),
          getOwnPropertyDescriptor: (fields, key) => {
            const value = read(fields, key);
            return value === undefined
              ? undefined
              : { value, enumerable: true, configurable: true, writable: true };
          },
        },
      ),
      id,
    );
  };

  // A list of the client's state: an array to every reader
  // (`length`, indexes, iteration, `Array.prototype` methods), whose
  // items are read from the Rust value when they are touched.
  const index = (key) => (typeof key === "string" && /^(0|[1-9]\d*)$/.test(key) ? Number(key) : -1);
  const list = (id, length) =>
    track(
      new Proxy([], {
        ...readOnlyTraps,
        get(items, key, receiver) {
          if (key === "length") return length;
          const at = index(key);
          if (at >= 0) return at < length ? decode(native.at(id, at)) : undefined;
          return Reflect.get(items, key, receiver);
        },
        has: (items, key) => {
          const at = index(key);
          return at >= 0 ? at < length : Reflect.has(items, key);
        },
      }),
      id,
    );

  // A text of the client's state, read by line and by range. The
  // read half of Monaco's ITextModel: lines and columns count from 1,
  // offsets and columns in UTF-16 code units.
  class TextModel {
    #id;
    constructor(id) {
      this.#id = id;
      track(this, id);
    }
    getValueLength() {
      return native.measure(this.#id, "length", 0, 0)[0];
    }
    getLineCount() {
      return native.measure(this.#id, "lines", 0, 0)[0];
    }
    getLineContent(lineNumber) {
      const line = lineNumber >= 1 ? native.read(this.#id, "line", lineNumber - 1, 0) : undefined;
      if (line === undefined) throw new RangeError(`no line ${lineNumber}`);
      return line;
    }
    getLineLength(lineNumber) {
      return this.getLineContent(lineNumber).length;
    }
    getLineMaxColumn(lineNumber) {
      return this.getLineLength(lineNumber) + 1;
    }
    getOffsetAt(position) {
      return native.measure(this.#id, "offset", position.lineNumber - 1, position.column - 1)[0];
    }
    getPositionAt(offset) {
      const [line, column] = native.measure(this.#id, "position", offset, 0);
      return { lineNumber: line + 1, column: column + 1 };
    }
    getValueInRange(range) {
      const start = this.getOffsetAt({ lineNumber: range.startLineNumber, column: range.startColumn });
      const end = this.getOffsetAt({ lineNumber: range.endLineNumber, column: range.endColumn });
      return native.read(this.#id, "slice", start, end);
    }
    getFullModelRange() {
      const endLineNumber = this.getLineCount();
      return { startLineNumber: 1, startColumn: 1, endLineNumber, endColumn: this.getLineMaxColumn(endLineNumber) };
    }
    // Occurrences of a plain string, at most `limit`, from `from` on.
    findMatches(searchString, { from, limit = 1000 } = {}) {
      const found = native.find(this.#id, String(searchString), from ? this.getOffsetAt(from) : 0, limit);
      const matches = [];
      for (let at = 0; at < found.length; at += 2) {
        const start = this.getPositionAt(found[at]);
        const end = this.getPositionAt(found[at + 1]);
        matches.push({
          range: {
            startLineNumber: start.lineNumber,
            startColumn: start.column,
            endLineNumber: end.lineNumber,
            endColumn: end.column,
          },
        });
      }
      return matches;
    }
    // The whole text: the one read that costs its length.
    getValue() {
      return native.read(this.#id, "value", 0, 0);
    }
    toString() {
      return this.getValue();
    }
    toJSON() {
      return this.getValue();
    }
  }

  // Calls the engine and decodes the result; a failure becomes an Error.
  const call = async (name, argument, about) => {
    let encoded;
    try {
      const json = JSON.stringify(argument === undefined ? null : argument);
      const id = about === undefined ? undefined : ids.get(about);
      encoded = await (id === undefined ? callNative(name, json) : callNative(name, json, id));
    } catch (refusal) {
      throw new Error(String(refusal));
    }
    return decode(encoded);
  };

  // An object with `read()` and `next()`: `read()` returns the current
  // snapshot, `next()` the first snapshot that differs from the last
  // one this object returned.
  const handle = (side, target, more) => {
    let last;
    const remember = (snapshot) => (last = snapshot);
    return Object.assign(
      {
        read: async () => remember(await call(`${side}.read`, target)),
        next: async () => remember(await call("wait", { side, target }, last)),
      },
      more,
    );
  };
  const readOnce = (side, target) => call(`${side}.read`, target);
  const operation = (side, at) => (op, more) => call(`${side}.do`, { op, ...at, ...more });

  const turn = (at, id) => handle("session", { kind: "turn", ...at, turn: id }, { id });

  const chat = (at) => {
    const run = operation("session", at);
    const me = handle("session", { kind: "chat", ...at }, {
      enter: () => run("enterChat"),
      turn: (id) => turn(at, id),
      loadOlder: () => run("loadOlder"),
      send: async (text) => (await run("send", { text: String(text) })).turn,
      stop: () => run("stop"),
      answer: (option) => run("answer", { option }),
      // Send, wait for the turn to end, return the finished turn.
      async ask(text) {
        const id = await me.send(text);
        let now = await me.read();
        while (now.live === id) now = await me.next();
        return turn(at, id).read();
      },
    });
    return me;
  };

  const session = (host, uri) => {
    const at = { host, session: uri };
    const run = operation("session", at);
    return handle("session", { kind: "session", ...at }, {
      host,
      uri,
      enter: () => run("enter"),
      chat: (id) => chat(id === undefined ? at : { ...at, chat: id }),
      newChat: async () => chat({ ...at, chat: (await run("newChat")).uri }),
      addFolder: (path) => run("addFolder", { path }),
      removeFolder: (path) => run("removeFolder", { path }),
      setConfig: (key, value) => run("setConfig", { key, value }),
      markRead: () => run("markRead"),
      changes: () => readOnce("session", { kind: "changes", ...at }),
      comments: () => readOnce("session", { kind: "comments", ...at }),
    });
  };

  const host = (key) =>
    handle("session", { kind: "host", host: key }, {
      sessions: () => readOnce("session", { kind: "sessions", host: key }),
      session: (uri) => session(key, uri),
      createSession: async (options) =>
        session(key, (await call("session.do", { op: "createSession", host: key, ...options })).uri),
    });

  const workbench = env.workbench
    ? handle("workbench", { kind: "workbench" }, {
        commands: (window) => call("workbench.do", { op: "commands", window }),
        run: (command, window) => call("workbench.do", { op: "run", command, window }),
        open: (place, window) => call("workbench.do", { op: "open", place, window }),
      })
    : null;

  // A document as a text model that can be edited. An edit applies to
  // the version the model was read at, or fails.
  class DocumentModel extends TextModel {
    #document;
    constructor(document) {
      super(ids.get(document.text));
      this.#document = document;
      this.uri = document.uri;
    }
    getVersionId() {
      return this.#document.versionId;
    }
    // Monaco's edits: `[{ range, text }]`, ranges of this model.
    async applyEdits(edits) {
      const encoded = edits.map(({ range, text }) => ({
        start: this.getOffsetAt({ lineNumber: range.startLineNumber, column: range.startColumn }),
        end: this.getOffsetAt({ lineNumber: range.endLineNumber, column: range.endColumn }),
        text: text == null ? "" : String(text),
      }));
      await call("docs.edit", { edits: encoded }, this.#document);
    }
  }

  const docs = env.docs
    ? {
        // The document's model, or null when there is no such document.
        async model(path) {
          const document = await call("docs.model", { path });
          return document === null ? null : new DocumentModel(document);
        },
        // Creates or replaces a whole document.
        write: (path, text) => call("docs.write", { path, text: String(text) }),
        show: (path) => call("docs.show", { path }),
      }
    : null;

  // The agent's words of a turn, joined.
  globalThis.text = (turn) =>
    turn.parts
      .filter((part) => part.kind === "said" && part.voice === "agent")
      .map((part) => part.text.getValue())
      .join("\n\n");

  const toLogText = (value) =>
    typeof value === "string" ? value : value instanceof TextModel ? value.getValue() : JSON.stringify(value);

  globalThis.__himark = {
    hosts: () => readOnce("session", { kind: "hosts" }),
    host,
    // The session of the window the script was run in.
    async here() {
      if (!workbench) throw new Error("this client has no workbench");
      const now = await workbench.read();
      const window = now.windows.find((each) => each.id === now.focusedWindow);
      if (!window) throw new Error("no window has focus");
      return session(window.session.host, window.session.uri);
    },
    workbench,
    docs,
    log: (...values) => logNative(values.map(toLogText).join(" ")),
  };
})();
