// The connection to the helper: one JSON object per line, both ways.

const PORT_AND_SECRET = "BROWSER_GECKO_LINK";
const EVERYTHING = 0xffffffff;

let output;

/** Connect, then call `onLine` with each message and `onClose` once it ends. */
export function connect(onLine, onClose) {
  const [port, secret] = Services.env.get(PORT_AND_SECRET).split(":");
  // Not for the processes pages run in.
  Services.env.set(PORT_AND_SECRET, "");
  const transport = Cc["@mozilla.org/network/socket-transport-service;1"]
    .getService(Ci.nsISocketTransportService)
    .createTransport([], "127.0.0.1", Number(port), null, null);
  // Any number of segments: writing never waits for the helper to read.
  output = Cc["@mozilla.org/binaryoutputstream;1"].createInstance(Ci.nsIBinaryOutputStream);
  output.setOutputStream(transport.openOutputStream(0, 65536, EVERYTHING));
  write(secret);

  const input = transport.openInputStream(0, 0, 0).QueryInterface(Ci.nsIAsyncInputStream);
  const bytes = Cc["@mozilla.org/binaryinputstream;1"].createInstance(Ci.nsIBinaryInputStream);
  bytes.setInputStream(input);
  const decoder = new TextDecoder();
  let parts = [];
  const read = {
    onInputStreamReady() {
      let text;
      try {
        const chunk = new ArrayBuffer(input.available());
        bytes.readArrayBuffer(chunk.byteLength, chunk);
        text = decoder.decode(chunk, { stream: true });
      } catch {
        onClose();
        return;
      }
      const lines = text.split("\n");
      const rest = lines.pop();
      for (const line of lines) {
        const whole = parts.join("") + line;
        parts = [];
        try {
          onLine(JSON.parse(whole));
        } catch (error) {
          log(error);
        }
      }
      if (rest) parts.push(rest);
      input.asyncWait(read, 0, 0, Services.tm.mainThread);
    },
  };
  input.asyncWait(read, 0, 0, Services.tm.mainThread);
}

function write(line) {
  const bytes = new TextEncoder().encode(line + "\n");
  output.writeByteArray(bytes);
}

/** Tell the browser `event`, about page `view` if given (`docs/engine-protocol.md`). */
export function emit(view, event) {
  write(JSON.stringify(view === null ? event : { view, ...event }));
}

/** For the browser's diagnostic log; the browser does nothing with it. */
export function log(error) {
  write(JSON.stringify({ log: `${error}${error?.stack ? `\n${error.stack}` : ""}` }));
}
