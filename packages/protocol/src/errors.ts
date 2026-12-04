/**
 * 协议错误与错误码（协议 §4）。
 *
 * 错误码是线上协议的一部分：对端可能比本端新，未知错误码必须降级为
 * `Unknown` 而不是让整条连接失败。
 */

export const ErrorCode = {
  /** 请求体不合法。 */
  BadRequest: 1,
  /** 未配对或身份验证失败。 */
  Unauthorized: 2,
  /** 已配对但权限不足（例如未授权的远程控制）。 */
  Denied: 3,
  /** 目标资源不存在（设备离线、路径不存在）。 */
  NotFound: 4,
  /** 版本不兼容。 */
  Incompatible: 5,
  /** 对端忙（已有独占会话）。 */
  Busy: 6,
  /** 内部错误。 */
  Internal: 7,
  /** 请求超时。 */
  Timeout: 8,
  /** 请求被取消。 */
  Cancelled: 9,
  /** 未知/未来错误码。 */
  Unknown: 0xff,
} as const;

export type ErrorCodeValue = (typeof ErrorCode)[keyof typeof ErrorCode];

/** 线上错误体：`{ code, msg? }`。 */
export interface ErrorBody {
  code: number;
  msg?: string;
}

/** 把任意数字规整为已知错误码。 */
export function normalizeErrorCode(code: number): ErrorCodeValue {
  const known = Object.values(ErrorCode) as number[];
  return known.includes(code) ? (code as ErrorCodeValue) : ErrorCode.Unknown;
}

/** 本地协议错误（不来自对端）。 */
export class ProtocolError extends Error {
  constructor(
    message: string,
    readonly kind:
      | 'bad-message'
      | 'unexpected-type'
      | 'frame'
      | 'closed'
      | 'version',
  ) {
    super(message);
    this.name = 'ProtocolError';
  }
}

/** 对端返回的错误。 */
export class RemoteError extends Error {
  constructor(
    readonly code: ErrorCodeValue,
    message: string,
  ) {
    super(message);
    this.name = 'RemoteError';
  }
}

/** 人类可读的错误说明（用于 UI 提示，PRD FR-2.6）。 */
export function describeErrorCode(code: ErrorCodeValue): string {
  switch (code) {
    case ErrorCode.BadRequest:
      return '请求格式不正确，请检查版本是否一致';
    case ErrorCode.Unauthorized:
      return '身份验证失败，请重新配对';
    case ErrorCode.Denied:
      return '对端拒绝了本次请求';
    case ErrorCode.NotFound:
      return '目标不存在或已离线';
    case ErrorCode.Incompatible:
      return '两端版本不兼容，请更新到同一版本';
    case ErrorCode.Busy:
      return '对端正忙，请稍后重试';
    case ErrorCode.Internal:
      return '对端内部错误';
    case ErrorCode.Timeout:
      return '请求超时，请检查网络';
    case ErrorCode.Cancelled:
      return '请求已取消';
    default:
      return '未知错误';
  }
}
