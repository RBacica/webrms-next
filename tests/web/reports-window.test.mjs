// Date-math tests for the Store Ranking tab's period windows.
// Run: node --test tests/web/reports-window.test.mjs
// (pins the clock by passing `now`, so no fixtures expire)
import test from "node:test";
import assert from "node:assert/strict";

import { periodWindow, iso } from "../../web/js/views/reports.js";

const d = (y, m, day, h = 12) => new Date(y, m - 1, day, h, 0, 0);

test("iso() is a local calendar date, not UTC", () => {
  // 00:30 local on 1 Jan is still 31 Dec in UTC (NZDT is UTC+13)
  assert.equal(iso(d(2027, 1, 1, 0)), "2027-01-01");
  assert.equal(iso(new Date(2027, 0, 1, 0, 30)), "2027-01-01");
});

test("today: single day, compared with the same weekday last week", () => {
  const w = periodWindow("today", d(2027, 1, 15));
  assert.deepEqual([w.from, w.to], ["2027-01-15", "2027-01-15"]);
  // 2027-01-15 is a Friday; 7 days earlier is also a Friday
  assert.deepEqual([w.cf, w.ct], ["2027-01-08", "2027-01-08"]);
  assert.match(w.note, /same day last week/);
});

test("week: Monday-start through today, compared like-for-like with last week", () => {
  const w = periodWindow("week", d(2027, 1, 13)); // Wednesday
  assert.deepEqual([w.from, w.to], ["2027-01-11", "2027-01-13"]);
  // same three weekdays last week — NOT the full previous week (that would show
  // a fake drop every time the current week is partial)
  assert.deepEqual([w.cf, w.ct], ["2027-01-04", "2027-01-06"]);
});

test("week: on a Monday the window is a single day", () => {
  const w = periodWindow("week", d(2027, 1, 11)); // Monday
  assert.deepEqual([w.from, w.to], ["2027-01-11", "2027-01-11"]);
  assert.deepEqual([w.cf, w.ct], ["2027-01-04", "2027-01-04"]);
});

test("week: Sunday stays in the week that started Monday", () => {
  const w = periodWindow("week", d(2027, 1, 17)); // Sunday
  assert.deepEqual([w.from, w.to], ["2027-01-11", "2027-01-17"]);
  assert.deepEqual([w.cf, w.ct], ["2027-01-04", "2027-01-10"]);
});

test("month: 1st through today, compared with the same day-span last month", () => {
  const w = periodWindow("month", d(2027, 1, 15));
  assert.deepEqual([w.from, w.to], ["2027-01-01", "2027-01-15"]);
  assert.deepEqual([w.cf, w.ct], ["2026-12-01", "2026-12-15"]);
});

test("month: comparison clamps to the previous month's length", () => {
  const w = periodWindow("month", d(2027, 3, 31));
  assert.deepEqual([w.from, w.to], ["2027-03-01", "2027-03-31"]);
  assert.deepEqual([w.cf, w.ct], ["2027-02-01", "2027-02-28"]);
});

test("custom: equal-length window immediately before the typed range", () => {
  // must agree with db::previous_window on the server
  const w = periodWindow("custom", d(2027, 1, 20), "2027-01-05", "2027-01-06");
  assert.deepEqual([w.from, w.to], ["2027-01-05", "2027-01-06"]);
  assert.deepEqual([w.cf, w.ct], ["2027-01-03", "2027-01-04"]);
});

test("custom: single day compares with the day before", () => {
  const w = periodWindow("custom", d(2027, 1, 20), "2027-01-05", "2027-01-05");
  assert.deepEqual([w.cf, w.ct], ["2027-01-04", "2027-01-04"]);
});
