// How much of a screen has been drawn since it was configured: a grid of CELL-pixel cells, each marked once something
// drawn covers it all (the screen's edge counting as its end). The display draws on a grid of 64 pixels (its tiles and
// the regions of its video), a multiple of these cells, so pieces of its pictures cover cells whole, however a cell of
// its own was filled. The server sends no word for "the screen is all here", and on a slow link its first refresh comes
// in parts: a screen is whole once every cell has been drawn. A cell only ever filled by pieces narrower than it (which
// the display does not draw) never counts: the page then shows the screen when its wait runs out (the viewer's
// `onWhole`), as it shows every screen without an older picture, without taking it for whole.

const CELL = 8;

export interface Area {
  x: number;
  y: number;
  w: number;
  h: number;
}

export class Coverage {
  private width = 0;
  private height = 0;
  private cols = 0;
  private rows = 0;
  private cells = new Uint8Array(0);
  private left = 0;

  /** A new screen of this size: nothing of it is drawn yet. */
  reset(width: number, height: number): void {
    [this.width, this.height] = [width, height];
    this.cols = Math.ceil(width / CELL);
    this.rows = Math.ceil(height / CELL);
    this.cells = new Uint8Array(this.cols * this.rows);
    this.left = this.cols * this.rows;
  }

  /** Every cell `area` covers whole is drawn; true when that made the screen whole. */
  mark(area: Area): boolean {
    if (this.left === 0 || area.w <= 0 || area.h <= 0) return false;
    const [x0, y0] = [Math.max(0, Math.ceil(area.x / CELL)), Math.max(0, Math.ceil(area.y / CELL))];
    const x1 = area.x + area.w >= this.width ? this.cols : Math.min(this.cols, Math.floor((area.x + area.w) / CELL));
    const y1 = area.y + area.h >= this.height ? this.rows : Math.min(this.rows, Math.floor((area.y + area.h) / CELL));
    for (let y = y0; y < y1; y++) {
      for (let x = x0; x < x1; x++) {
        const i = y * this.cols + x;
        if (this.cells[i] === 0) {
          this.cells[i] = 1;
          this.left--;
        }
      }
    }
    return this.left === 0;
  }

  /** Whether every cell `area` reaches has been drawn. */
  covers(area: Area): boolean {
    if (this.left === 0) return this.cols > 0;
    const [x0, y0] = [Math.max(0, Math.floor(area.x / CELL)), Math.max(0, Math.floor(area.y / CELL))];
    const x1 = Math.min(this.cols, Math.ceil((area.x + area.w) / CELL));
    const y1 = Math.min(this.rows, Math.ceil((area.y + area.h) / CELL));
    for (let y = y0; y < y1; y++) for (let x = x0; x < x1; x++) if (this.cells[y * this.cols + x] === 0) return false;
    return true;
  }

  /** Whether every cell of a configured screen has been drawn. */
  get whole(): boolean {
    return this.cols > 0 && this.left === 0;
  }
}
