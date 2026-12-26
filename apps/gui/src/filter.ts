// 观察者输入模式过滤器：从显示流中剔除会改变终端输入行为的 DEC 私有模式
// （鼠标上报、焦点事件、bracketed paste），防止只读观察窗口被终端内应用
// 切换成可交互/可粘贴状态。对可能跨 chunk 的转义序列做尾部暂存。

const BLOCKED = new Set([9, 1000, 1002, 1003, 1004, 1005, 1006, 1015, 2004]);
const PARTIAL_ESC_RE = /^\x1b(?:\[(?:\?(?:\d+(?:;\d*)*;?)?)?)?$/;

export class InputModeFilter {
  private pending = "";

  reset() {
    this.pending = "";
  }

  feed(chunk: string): string {
    if (!chunk) return "";
    let data = this.pending + chunk;
    this.pending = "";

    const out: string[] = [];
    let i = 0;
    let plainStart = 0;
    const flushPlain = (end: number) => {
      if (end > plainStart) out.push(data.slice(plainStart, end));
    };

    while (i < data.length) {
      const esc = data.indexOf("\x1b", i);
      if (esc < 0) break;
      if (data[esc + 1] !== "[") {
        i = esc + 1;
        continue;
      }
      if (esc + 2 >= data.length) {
        // 可能是跨 chunk 的 CSI 前缀
        flushPlain(esc);
        this.pending = data.slice(esc);
        return out.join("");
      }
      if (data[esc + 2] !== "?") {
        i = esc + 3;
        continue;
      }
      // 读取参数直到终结字节
      let j = esc + 3;
      while (j < data.length) {
        const c = data.charCodeAt(j);
        if (c >= 0x30 && c <= 0x3f) {
          j++;
          continue;
        }
        break;
      }
      if (j >= data.length) {
        flushPlain(esc);
        this.pending = data.slice(esc);
        return out.join("");
      }
      const final = data[j];
      if (final !== "h" && final !== "l") {
        i = j + 1;
        continue;
      }
      const params = data.slice(esc + 3, j);
      const modes = params.split(";").map((p) => parseInt(p, 10)).filter((n) => Number.isFinite(n));
      if (modes.some((m) => BLOCKED.has(m))) {
        flushPlain(esc);
        const kept = modes.filter((m) => !BLOCKED.has(m));
        if (kept.length > 0) {
          out.push(`\x1b[?${kept.join(";")}${final}`);
        }
        plainStart = j + 1;
        i = j + 1;
        continue;
      }
      i = j + 1;
    }
    flushPlain(data.length);
    return out.join("");
  }
}

// 用于测试/调试判断尾部是否是潜在转义序列前缀（未使用，保留导出避免死代码警告）
export function isPartialEscape(s: string): boolean {
  return PARTIAL_ESC_RE.test(s);
}
