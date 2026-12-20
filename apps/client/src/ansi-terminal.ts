export type TerminalCell = {
  char: string;
  fg: string;
  bg: string;
  bold: boolean;
  dim: boolean;
  underline: boolean;
};

const DEFAULT_FG = "#d8e0ef";
const DEFAULT_BG = "#090d13";
const COLORS = [
  "#10121c", "#ff91a2", "#85e5cb", "#f1cf87",
  "#91adff", "#c1b2ff", "#8cdbe5", "#d8e0ef",
  "#9096b1", "#ffb6c1", "#a8f0d9", "#ffe1a6",
  "#b8caff", "#d9caff", "#bceff5", "#edf0ff",
];

function blankCell(): TerminalCell {
  return { char: "", fg: DEFAULT_FG, bg: DEFAULT_BG, bold: false, dim: false, underline: false };
}

function isCombining(code: number) {
  return (code >= 0x300 && code <= 0x36f) || (code >= 0x1ab0 && code <= 0x1aff) || (code >= 0x20d0 && code <= 0x20ff);
}

function charWidth(char: string) {
  const code = char.codePointAt(0) ?? 0;
  if (isCombining(code)) return 0;
  if (code >= 0x1100 && (
    code <= 0x115f || code === 0x2329 || code === 0x232a ||
    (code >= 0x2e80 && code <= 0xa4cf) || (code >= 0xac00 && code <= 0xd7a3) ||
    (code >= 0xf900 && code <= 0xfaff) || (code >= 0xfe10 && code <= 0xfe19) ||
    (code >= 0xfe30 && code <= 0xfe6f) || (code >= 0xff00 && code <= 0xff60) ||
    (code >= 0xffe0 && code <= 0xffe6) || (code >= 0x1f300 && code <= 0x1faff)
  )) return 2;
  return 1;
}

function color256(value: number) {
  if (value < 16) return COLORS[value] ?? DEFAULT_FG;
  if (value >= 232) {
    const gray = Math.round(8 + (value - 232) * 10);
    return `rgb(${gray}, ${gray}, ${gray})`;
  }
  const index = value - 16;
  const r = Math.floor(index / 36);
  const g = Math.floor((index % 36) / 6);
  const b = index % 6;
  const channel = (part: number) => part === 0 ? 0 : 55 + part * 40;
  return `rgb(${channel(r)}, ${channel(g)}, ${channel(b)})`;
}

function parseNumber(value: string | undefined, fallback: number) {
  const next = Number(value);
  return Number.isFinite(next) && next > 0 ? next : fallback;
}

export class AnsiTerminal {
  cols: number;
  rows: number;
  cursorX = 0;
  cursorY = 0;
  cursorVisible = true;
  alternate = false;

  private grid: TerminalCell[][] = [];
  private savedCursor = { x: 0, y: 0 };
  private fg = DEFAULT_FG;
  private bg = DEFAULT_BG;
  private bold = false;
  private dim = false;
  private underline = false;

  constructor(cols: number, rows: number) {
    this.cols = Math.max(2, cols);
    this.rows = Math.max(2, rows);
    this.resetGrid();
  }

  resize(cols: number, rows: number) {
    const nextCols = Math.max(2, cols);
    const nextRows = Math.max(2, rows);
    if (nextCols === this.cols && nextRows === this.rows) return;
    const next = Array.from({ length: nextRows }, (_, y) => Array.from({ length: nextCols }, (_, x) => this.grid[y]?.[x] ?? blankCell()));
    this.cols = nextCols;
    this.rows = nextRows;
    this.grid = next;
    this.cursorX = Math.min(this.cursorX, this.cols - 1);
    this.cursorY = Math.min(this.cursorY, this.rows - 1);
  }

  reset(cols = this.cols, rows = this.rows) {
    this.cols = Math.max(2, cols);
    this.rows = Math.max(2, rows);
    this.cursorX = 0;
    this.cursorY = 0;
    this.cursorVisible = true;
    this.alternate = false;
    this.fg = DEFAULT_FG;
    this.bg = DEFAULT_BG;
    this.bold = false;
    this.dim = false;
    this.underline = false;
    this.resetGrid();
  }

  apply(ansi: string, reset: boolean, cols: number, rows: number, fallbackScreen?: string) {
    if (reset) this.reset(cols, rows);
    else this.resize(cols, rows);
    if (ansi) this.feed(ansi);
    else if (reset && fallbackScreen) this.feed(fallbackScreen);
  }

  cell(x: number, y: number) {
    return this.grid[y]?.[x] ?? blankCell();
  }

  text() {
    return this.grid.map((row) => row.map((cell) => cell.char).join("").replace(/\s+$/, "")).join("\n");
  }

  private resetGrid() {
    this.grid = Array.from({ length: this.rows }, () => Array.from({ length: this.cols }, blankCell));
  }

  private clearCell(x: number, y: number) {
    if (this.grid[y]?.[x]) this.grid[y][x] = blankCell();
  }

  private clearLine(start: number, end: number) {
    for (let x = Math.max(0, start); x <= Math.min(this.cols - 1, end); x += 1) this.clearCell(x, this.cursorY);
  }

  private clearScreen(start: number, end: number) {
    for (let y = Math.max(0, start); y <= Math.min(this.rows - 1, end); y += 1) {
      for (let x = 0; x < this.cols; x += 1) this.clearCell(x, y);
    }
  }

  private scroll(lines = 1) {
    for (let index = 0; index < lines; index += 1) {
      this.grid.shift();
      this.grid.push(Array.from({ length: this.cols }, blankCell));
    }
    this.cursorY = this.rows - 1;
  }

  private write(char: string) {
    const width = charWidth(char);
    if (width === 0) {
      const previous = this.grid[this.cursorY]?.[Math.max(0, this.cursorX - 1)];
      if (previous) previous.char += char;
      return;
    }
    if (this.cursorX >= this.cols) {
      this.cursorX = 0;
      this.cursorY += 1;
    }
    if (this.cursorY >= this.rows) this.scroll(this.cursorY - this.rows + 1);
    const cell = this.grid[this.cursorY][this.cursorX];
    cell.char = char;
    cell.fg = this.bold ? this.brighten(this.fg) : this.fg;
    cell.bg = this.bg;
    cell.bold = this.bold;
    cell.dim = this.dim;
    cell.underline = this.underline;
    if (width === 2 && this.cursorX + 1 < this.cols) this.clearCell(this.cursorX + 1, this.cursorY);
    this.cursorX += width;
  }

  private brighten(color: string) {
    if (color.startsWith("#") && color.length === 7) {
      const channel = (offset: number) => Math.min(255, Number.parseInt(color.slice(offset, offset + 2), 16) + 32).toString(16).padStart(2, "0");
      return `#${channel(1)}${channel(3)}${channel(5)}`;
    }
    return color;
  }

  private sgr(params: number[]) {
    const values = params.length ? params : [0];
    for (let index = 0; index < values.length; index += 1) {
      const value = values[index];
      if (value === 0) {
        this.fg = DEFAULT_FG;
        this.bg = DEFAULT_BG;
        this.bold = false;
        this.dim = false;
        this.underline = false;
      } else if (value === 1) this.bold = true;
      else if (value === 2) this.dim = true;
      else if (value === 4) this.underline = true;
      else if (value === 22) { this.bold = false; this.dim = false; }
      else if (value === 24) this.underline = false;
      else if (value === 39) this.fg = DEFAULT_FG;
      else if (value === 49) this.bg = DEFAULT_BG;
      else if (value >= 30 && value <= 37) this.fg = COLORS[value - 30];
      else if (value >= 40 && value <= 47) this.bg = COLORS[value - 40];
      else if (value >= 90 && value <= 97) this.fg = COLORS[value - 90 + 8];
      else if (value >= 100 && value <= 107) this.bg = COLORS[value - 100 + 8];
      else if (value === 38 || value === 48) {
        const target = value === 38 ? "fg" : "bg";
        const mode = values[index + 1];
        if (mode === 5) {
          const color = color256(values[index + 2] ?? 7);
          if (target === "fg") this.fg = color;
          else this.bg = color;
          index += 2;
        } else if (mode === 2) {
          const color = `rgb(${values[index + 2] ?? 255}, ${values[index + 3] ?? 255}, ${values[index + 4] ?? 255})`;
          if (target === "fg") this.fg = color;
          else this.bg = color;
          index += 4;
        }
      }
    }
  }

  private csi(raw: string, final: string) {
    const privateMode = raw.startsWith("?");
    const clean = raw.replace(/^[?>!]/, "");
    const values = clean.split(";").map((value) => Number(value)).map((value) => Number.isFinite(value) ? value : 0);
    const first = values[0] ?? 0;
    if (final === "m") return this.sgr(values);
    if (final === "H" || final === "f") {
      this.cursorY = Math.min(this.rows - 1, parseNumber(clean.split(";")[0], 1) - 1);
      this.cursorX = Math.min(this.cols - 1, parseNumber(clean.split(";")[1], 1) - 1);
    } else if (final === "A") this.cursorY = Math.max(0, this.cursorY - parseNumber(clean, 1));
    else if (final === "B" || final === "e") this.cursorY = Math.min(this.rows - 1, this.cursorY + parseNumber(clean, 1));
    else if (final === "C" || final === "a") this.cursorX = Math.min(this.cols - 1, this.cursorX + parseNumber(clean, 1));
    else if (final === "D") this.cursorX = Math.max(0, this.cursorX - parseNumber(clean, 1));
    else if (final === "G" || final === "`") this.cursorX = Math.min(this.cols - 1, parseNumber(clean, 1) - 1);
    else if (final === "d") this.cursorY = Math.min(this.rows - 1, parseNumber(clean, 1) - 1);
    else if (final === "J") {
      if (first === 0) this.clearScreen(this.cursorY, this.rows - 1);
      else if (first === 1) this.clearScreen(0, this.cursorY);
      else this.clearScreen(0, this.rows - 1);
    } else if (final === "K") {
      if (first === 0) this.clearLine(this.cursorX, this.cols - 1);
      else if (first === 1) this.clearLine(0, this.cursorX);
      else this.clearLine(0, this.cols - 1);
    } else if (final === "X") this.clearLine(this.cursorX, this.cursorX + parseNumber(clean, 1) - 1);
    else if (final === "P") {
      const count = parseNumber(clean, 1);
      const row = this.grid[this.cursorY];
      row.splice(this.cursorX, count);
      row.push(...Array.from({ length: count }, blankCell));
    } else if (final === "@") {
      const count = parseNumber(clean, 1);
      const row = this.grid[this.cursorY];
      row.splice(this.cursorX, 0, ...Array.from({ length: count }, blankCell));
      row.length = this.cols;
    } else if (final === "s") this.savedCursor = { x: this.cursorX, y: this.cursorY };
    else if (final === "u") { this.cursorX = this.savedCursor.x; this.cursorY = this.savedCursor.y; }
    else if (final === "h" && privateMode && values.includes(25)) this.cursorVisible = true;
    else if (final === "l" && privateMode && values.includes(25)) this.cursorVisible = false;
    else if (final === "h" && privateMode && values.includes(1049)) {
      this.alternate = true;
      this.clearScreen(0, this.rows - 1);
      this.cursorX = 0;
      this.cursorY = 0;
    } else if (final === "l" && privateMode && values.includes(1049)) this.alternate = false;
  }

  private feed(ansi: string) {
    let index = 0;
    while (index < ansi.length) {
      const char = ansi[index];
      if (char === "\x1b") {
        const next = ansi[index + 1];
        if (next === "[") {
          let end = index + 2;
          while (end < ansi.length && !/[\x40-\x7e]/.test(ansi[end])) end += 1;
          if (end >= ansi.length) break;
          this.csi(ansi.slice(index + 2, end), ansi[end]);
          index = end + 1;
          continue;
        }
        if (next === "]") {
          let end = index + 2;
          while (end < ansi.length && ansi[end] !== "\x07" && !(ansi[end] === "\x1b" && ansi[end + 1] === "\\")) end += 1;
          index = ansi[end] === "\x1b" ? end + 2 : end + 1;
          continue;
        }
        if (next === "7") this.savedCursor = { x: this.cursorX, y: this.cursorY };
        else if (next === "8") { this.cursorX = this.savedCursor.x; this.cursorY = this.savedCursor.y; }
        else if (next === "c") this.reset();
        index += 2;
        continue;
      }
      if (char === "\r") this.cursorX = 0;
      else if (char === "\n") {
        this.cursorY += 1;
        if (this.cursorY >= this.rows) this.scroll(this.cursorY - this.rows + 1);
      } else if (char === "\b") this.cursorX = Math.max(0, this.cursorX - 1);
      else if (char === "\t") this.cursorX = Math.min(this.cols - 1, this.cursorX + (8 - (this.cursorX % 8)));
      else if (char >= " " && char !== "\x7f") {
        const codePoint = ansi.codePointAt(index) ?? char.codePointAt(0) ?? 0;
        const glyph = String.fromCodePoint(codePoint);
        this.write(glyph);
        index += glyph.length;
        continue;
      }
      index += 1;
    }
  }
}
