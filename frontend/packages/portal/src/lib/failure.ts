/** An error answer of the API, with text that can be shown. */
export class ApiFailure extends Error {
  readonly status: number;
  readonly code: string;
  readonly fields: Record<string, string>;
  /** Seconds until another attempt makes sense, if the API said so. */
  readonly retryAfter: number | null;
  constructor(status: number, code: string, message: string, fields: Record<string, string> = {}, retryAfter: number | null = null) {
    super(message);
    this.status = status;
    this.code = code;
    this.fields = fields;
    this.retryAfter = retryAfter;
  }
}
export const codeOf = (error: unknown) => (error instanceof ApiFailure ? error.code : "");
/** Somebody has left the window that asks for the own password: nothing is wrong. */
export const CANCELLED = "CANCELLED";
