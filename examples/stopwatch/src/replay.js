"use strict";
// Browser replay for test/browser.sh (loaded only when the example runs with
// CASCABEL_TEST_REPLAY=1). After the runtime has mounted, it fires real click events
// through the DOM and records what the page shows into #replay-result, which the test
// reads from Chromium's --dump-dom output. Under --virtual-time-budget, timers run on
// virtual time, so the stopwatch ticks without waiting.
(function () {
  const log = [];
  const q = function (s) { return document.querySelector(s); };
  function note(label, ok) { log.push((ok ? "PASS " : "FAIL ") + label); }
  function click(el) { el.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true })); }
  function finish() {
    const out = q("#replay-result");
    out.textContent = log.join("\n") + "\nDONE";
  }
  function later(ms, f) { setTimeout(f, ms); }
  document.addEventListener("DOMContentLoaded", function () {
    later(0, function () {
      // Adoption kept the server's nodes: the counter's span is the same element.
      const span = q(".counter .count");
      const buttons = document.querySelectorAll(".counter button");
      note("counter adopted, reads 0", span && span.textContent === "0" && buttons[2].disabled);
      click(buttons[1]); click(buttons[1]); // + +
      note("counter after + + reads 2", q(".counter .count").textContent === "2");
      note("same span element after patch", q(".counter .count") === span);
      note("reset enabled", !buttons[2].disabled);
      click(buttons[0]); // -
      note("counter after - reads 1", span.textContent === "1");
      click(buttons[2]); // reset
      note("counter after reset reads 0, reset disabled", span.textContent === "0" && buttons[2].disabled);
      // Click on the text node inside a button: delegated walk-up from the target.
      buttons[1].firstChild.dispatchEvent(new MouseEvent("click", { bubbles: true }));
      note("click on inner text node dispatches", span.textContent === "1");

      const sw = q(".stopwatch");
      const start = sw.querySelectorAll("button")[0], stop = sw.querySelectorAll("button")[1];
      note("stopwatch adopted: Stop hidden", stop.hidden && !start.hidden);
      click(start);
      note("after Start: Start hidden, Stop shown", start.hidden && !stop.hidden);
      later(2600, function () {
        const clock = q(".stopwatch .elapsed").textContent;
        note("ticks advanced the clock (" + clock + ")", /^00:00:0[2-3]$/.test(clock));
        click(stop);
        note("after Stop: Start shown", !start.hidden && stop.hidden);
        const ms = Number(q("#save input").value);
        note("form value holds elapsed ms (" + ms + ")", ms >= 2000 && ms < 4000);
        later(1000, function () {
          const lis = document.querySelectorAll("#entries li");
          note("refresh put the server's fragment into the slot (" + lis.length + " li)", lis.length === 1 && /^00:00:0[2-3]$/.test(lis[0].textContent));
          const clock2 = q(".stopwatch .elapsed").textContent;
          later(1000, function () {
            note("no ticks after Stop", q(".stopwatch .elapsed").textContent === clock2);
            click(sw.querySelectorAll("button")[0]);
            later(300, function () {
              note("slot kept after later patches", document.querySelectorAll("#entries li").length === 1);
              finish();
            });
          });
        });
      });
    });
  });
})();
