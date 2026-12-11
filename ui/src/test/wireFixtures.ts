import fixtures from "../ipc/transport/wire.fixtures.json?raw";

/** One HTTP answer of the fixtures. */
export interface WireAnswer {
  status: number;
  body: unknown;
}

export interface WireFixtures {
  callOk: WireAnswer;
  callOkNull: WireAnswer;
  callError: WireAnswer;
  sessionEnded: WireAnswer;
  csrfRefused: WireAnswer;
  unknownCommand: WireAnswer;
  tabNotConnected: WireAnswer;
  limit: WireAnswer;
  session: WireAnswer;
  logout: WireAnswer;
  frameChannel: string;
  frameEvent: string;
  frameHeartbeat: string;
  frameBinaryHex: string;
  channelArg: { __channel: number };
}

/** The wire fixtures of the web contracts (section 2.6), which the server's tests read too. */
export const WIRE = JSON.parse(fixtures) as WireFixtures;

/** The bytes of a hex string such as `0000000768690a`. */
export function hexBytes(hex: string): ArrayBuffer {
  const bytes = new Uint8Array(hex.length / 2);
  for (let i = 0; i < bytes.length; i += 1) {
    bytes[i] = Number.parseInt(hex.slice(i * 2, i * 2 + 2), 16);
  }
  return bytes.buffer;
}
