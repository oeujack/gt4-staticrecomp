/*
 * Settings > LAN play (TASK-177): find friends on the same network (Radmin VPN or a home LAN), host or join a lobby,
 * check that everyone runs the same game, and agree on the start. The launcher does not start the game from a lobby
 * yet (TASK-175): the start stops at the plan, with a notice.
 *
 * Commands (src/lan.rs; each returns the view below): lan_state, lan_browse (opens the lobby list), lan_set_adapter,
 * lan_set_name, lan_add_address, lan_host, lan_join, lan_set_ready, lan_start, lan_leave, lan_stop (the page was left;
 * a lobby stays open). The `lan-state` event carries the same view whenever the network changes it.
 *
 * View: {adapters: [{id, name, address, radmin}], adapter_choice, adapter, adapters_failed, radmin_found, player_name,
 *        lobby_name, max_players, max_players_limit, hosted_before, addresses, port, ready_to_play, notice,
 *        mode: "idle"|"browsing"|"joining"|"hosting"|"member"|"started", lobbies: [{key, address, name, host_name,
 *        players, max_players, phase, problem}], lobby: {name, host_name?, is_host, phase, max_players, local_slot,
 *        local_ready, players: [{slot, name, ready, is_host, is_you}], start_blocker, refusals: [{name, reason}]}, plan}
 * Errors are `lan:<code>`, shown as `lan.error.<code>`.
 */
(function (root) {
  "use strict";
  var GT4 = (root.GT4 = root.GT4 || {});
  var h = GT4.ui.h;
  var T = function (key, params) { return GT4.t(key, params); };

  // The page that is drawn now, if any: the `lan-state` event repaints it.
  var mounted = null;

  GT4.backend.listen("lan-state", function (view) {
    if (mounted) {
      mounted.update(view);
    }
  });

  // Error text: `lan:<code>` in the player's language, anything else as it came.
  function errorText(err) {
    var text = GT4.errorText ? GT4.errorText(err) : String(err);
    if (text.indexOf("lan:") === 0) {
      return T("lan.error." + text.slice(4));
    }
    return text;
  }
  GT4.lanErrorText = errorText;

  function valueText(value) {
    if (value === null || value === undefined) {
      return T("lan.value.missing");
    }
    if (value === "on") {
      return T("lan.value.on");
    }
    if (value === "off") {
      return T("lan.value.off");
    }
    return String(value);
  }

  // A settings row's label, or the name of a game patch the launcher always passes (lan.key.<key>).
  function settingName(key) {
    var patch = T("lan.key." + key);
    if (patch !== "lan.key." + key) {
      return patch;
    }
    var label = T("setting." + key + ".label");
    return label === "setting." + key + ".label" ? key : label;
  }

  function targetName(target) {
    return target === "spec2" ? T("lan.target.spec2") : T("lan.target.gt4");
  }

  // Why two launchers cannot play together (the host's identity against ours), in plain words.
  function problemText(problem) {
    switch (problem && problem.kind) {
      case "game_target":
        return T("lan.problem.game_target", { host: targetName(problem.host), guest: targetName(problem.guest) });
      case "executable":
        return T("lan.problem.executable");
      case "game_data":
        return T("lan.problem.game_data");
      case "launcher_version":
        return T("lan.problem.launcher_version", { host: problem.host, guest: problem.guest });
      case "simulation_setting":
        return T("lan.problem.setting", { setting: settingName(problem.key), host: valueText(problem.host), guest: valueText(problem.guest) });
      default:
        return T("lan.problem.unknown");
    }
  }

  function refusalText(reason) {
    switch (reason && reason.kind) {
      case "incompatible": return problemText(reason.detail);
      case "lobby_full": return T("lan.refusal.lobby_full");
      case "name_taken": return T("lan.refusal.name_taken");
      case "already_started": return T("lan.refusal.already_started");
      case "wrong_lobby": return T("lan.refusal.wrong_lobby");
      default: return T("lan.problem.unknown");
    }
  }

  function closeText(reason) {
    switch (reason && reason.kind) {
      case "refused": return T("lan.closed.refused", { reason: refusalText(reason.refusal) });
      case "protocol_mismatch": return T("lan.closed.protocol_mismatch");
      case "host_unreachable": return T("lan.closed.host_unreachable");
      case "host_timed_out": return T("lan.closed.host_timed_out");
      case "host_closed": return T("lan.closed.host_closed");
      case "removed": return T("lan.closed.removed");
      default: return T("lan.problem.unknown");
    }
  }

  function noticeText(notice) {
    if (!notice) {
      return "";
    }
    if (notice.kind === "start_failed") {
      return T("lan.notice.start_failed");
    }
    if (notice.kind === "closed") {
      return closeText(notice.reason);
    }
    return "";
  }

  GT4.lanText = { problem: problemText, refusal: refusalText, close: closeText, notice: noticeText, error: errorText };

  // A text box in a dialog (the same pattern as Rename on the Saves page). Enter confirms.
  function askText(options) {
    var input = h("input", {
      class: "modal-input",
      type: "text",
      maxlength: String(options.maxLength),
      value: options.value || "",
      placeholder: options.placeholder || "",
      "aria-label": options.label,
      data: { lanInput: options.id }
    });
    var dialog = GT4.ui.openDialog({
      title: options.title,
      text: options.text || "",
      body: [input].concat(options.extra || []),
      buttons: [
        { label: T("common.cancel") },
        { label: options.confirm, primary: true, run: function () { options.submit(input.value); } }
      ]
    });
    dialog.el.classList.add("lan-dialog");
    input.addEventListener("keydown", function (event) {
      if (event.key === "Enter") {
        event.preventDefault();
        options.submit(input.value);
        dialog.close();
      }
    });
    input.focus({ preventScroll: true });
    input.select();
    return dialog;
  }

  GT4.tabPages = GT4.tabPages || {};
  GT4.tabPages.lan = function (content, host) {
    var body = h("div", { class: "lan-page" });
    var view = null;
    var problem = ""; // why the list cannot open (an error code), shown in place of the list
    var checking = false; // the first opening reads the game files once (a few seconds), then they are remembered
    var lastNotice = "";
    var entering = true;

    content.appendChild(h("h1", { text: T("lan.page_title") }));
    content.appendChild(h("p", { class: "note", text: T("lan.page_note") }));
    content.appendChild(body);

    function call(command, args) {
      return GT4.backend.call(command, args || {}).then(function (next) {
        if (next) {
          update(next);
        }
        return next;
      }, function (err) {
        GT4.ui.toast(errorText(err), true);
        throw err;
      });
    }

    function quiet(promise) {
      return promise.catch(function () {});
    }

    function inLobby() {
      return !!view && (view.mode === "hosting" || view.mode === "member" || view.mode === "joining" || view.mode === "started");
    }

    // The row a key press is on, so a repaint puts the focus back on the same control.
    function focusKey() {
      var el = document.activeElement;
      if (!el || !body.contains(el)) {
        return null;
      }
      return el.getAttribute("data-lan") || null;
    }

    function restoreFocus(key) {
      if (!key) {
        return;
      }
      var target = body.querySelector("[data-lan=\"" + key + "\"]");
      if (target && !target.disabled) {
        target.focus({ preventScroll: true });
      } else {
        // The control is gone (for example the lobby closed): the first control of the page.
        var first = body.querySelector("button:not([disabled]), [data-focusable]:not([aria-disabled=\"true\"])");
        if (first) {
          first.focus({ preventScroll: true });
        }
      }
    }

    function button(key, label, run, options) {
      options = options || {};
      return h("button", {
        class: "btn small" + (options.primary ? " primary" : "") + (options.danger ? " danger" : ""),
        type: "button",
        disabled: !!options.disabled,
        data: { lan: key },
        on: { click: run }
      }, label);
    }

    function row(key, title, detail, controls, extraClass) {
      return h("div", { class: "row game-row lan-row" + (extraClass ? " " + extraClass : ""), data: { row: key } }, [
        h("div", { class: "k" }, [
          h("span", { text: title }),
          detail ? h("span", { class: "val", text: detail }) : null
        ]),
        controls ? h("div", { class: "ctl buttons" }, controls) : null
      ]);
    }

    // --- Network: adapter and name -------------------------------------------------------------------------------

    function adapterRow() {
      var autoLabel = view.radmin_found ? T("lan.adapter_auto_radmin") : T("lan.adapter_auto");
      var options = [{ value: "auto", text: autoLabel }].concat(view.adapters.map(function (adapter) {
        return { value: adapter.id, text: adapter.name + " — " + adapter.address };
      }));
      var detail = view.adapter
        ? T("lan.adapter_address", { address: view.adapter.address })
        : T(view.adapters_failed ? "lan.adapter_failed" : "lan.adapter_none");
      var selector = GT4.optionSelector({
        id: "lan-adapter",
        label: T("lan.adapter"),
        options: options,
        current: view.adapter_choice,
        disabled: inLobby(),
        onChange: function (value) {
          quiet(call("lan_set_adapter", { choice: value }));
        }
      });
      selector.setAttribute("data-lan", "adapter");
      return h("div", { class: "row game-row lan-row", data: { row: "adapter" } }, [
        h("div", { class: "k" }, [h("span", { text: T("lan.adapter") }), h("span", { class: "val", text: detail })]),
        h("div", { class: "ctl wide" }, [selector])
      ]);
    }

    function changeName() {
      askText({
        id: "name",
        title: T("lan.name_title"),
        text: T("lan.name_text"),
        label: T("lan.name"),
        value: view.player_name,
        maxLength: 24,
        confirm: T("lan.name_save"),
        submit: function (value) { quiet(call("lan_set_name", { name: value })); }
      });
    }

    function networkSection() {
      var nodes = [h("div", { class: "group", text: T("lan.section_network") }), adapterRow()];
      if (!view.radmin_found) {
        nodes.push(h("p", { class: "note lan-hint", data: { lanHint: "radmin" }, text: T("lan.radmin_hint") }));
      }
      nodes.push(row("name", T("lan.name"), view.player_name, [
        button("name", T("lan.change"), changeName, { disabled: inLobby() })
      ]));
      return nodes;
    }

    // --- The lobby list --------------------------------------------------------------------------------------------

    function hostDialog() {
      var slots = view.max_players || view.max_players_limit;
      var options = [];
      for (var count = 2; count <= view.max_players_limit; count++) {
        options.push({ value: count, text: T("lan.slots_value", { count: count }) });
      }
      var slotSelector = GT4.optionSelector({
        id: "lan-slots",
        label: T("lan.slots"),
        options: options,
        current: slots,
        onChange: function (value) { slots = Number(value); }
      });
      var extra = [h("div", { class: "lan-dialog-row" }, [h("span", { text: T("lan.slots") }), slotSelector])];
      if (!view.hosted_before) {
        extra.push(h("p", { class: "lan-firewall", data: { lanNote: "firewall" }, text: T("lan.firewall_note") }));
      }
      askText({
        id: "lobby",
        title: T("lan.host_title"),
        text: T("lan.host_text"),
        label: T("lan.lobby_name"),
        value: view.lobby_name || T("lan.default_lobby_name", { name: view.player_name }),
        maxLength: 32,
        confirm: T("lan.host"),
        extra: extra,
        submit: function (value) { quiet(call("lan_host", { name: value, slots: slots })); }
      });
    }

    function addressDialog() {
      askText({
        id: "address",
        title: T("lan.address_title"),
        text: T("lan.address_text"),
        label: T("lan.address"),
        placeholder: "26.12.34.56",
        maxLength: 21,
        confirm: T("lan.address_add"),
        submit: function (value) {
          quiet(call("lan_add_address", { address: value }).then(function () {
            GT4.ui.toast(T("lan.address_added", { address: value.trim() }));
          }));
        }
      });
    }

    function lobbyRow(lobby) {
      var detail = T("lan.lobby_detail", {
        host: lobby.host_name, players: lobby.players, max: lobby.max_players, address: lobby.address
      });
      var blocked = "";
      if (lobby.problem) {
        blocked = problemText(lobby.problem);
      } else if (lobby.phase === "full") {
        blocked = T("lan.lobby_full");
      } else if (lobby.phase === "starting" || lobby.phase === "started") {
        blocked = T("lan.lobby_started");
      }
      var node = row("lobby:" + lobby.key, lobby.name, detail, [
        button("join:" + lobby.key, T("lan.join"), function () { quiet(call("lan_join", { key: lobby.key })); }, {
          primary: !blocked, disabled: !!blocked
        })
      ], lobby.problem ? "is-incompatible" : "");
      if (blocked) {
        node.querySelector(".k").appendChild(h("span", { class: "lan-problem", text: blocked }));
      }
      return node;
    }

    function listSection() {
      var nodes = [h("div", { class: "group", text: T("lan.section_play") })];
      nodes.push(row("host", T("lan.host_row"), T("lan.host_row_detail", { count: view.max_players_limit }), [
        button("host", T("lan.host"), hostDialog, { primary: true })
      ]));
      nodes.push(row("address", T("lan.address_row"),
        view.addresses.length ? T("lan.address_row_known", { list: view.addresses.join(", ") }) : T("lan.address_row_detail"),
        [button("address", T("lan.address_add"), addressDialog)]));
      nodes.push(h("div", { class: "group", text: T("lan.section_lobbies") }));
      if (!view.lobbies.length) {
        nodes.push(h("p", { class: "note lan-empty", text: T("lan.no_lobbies") }));
      }
      view.lobbies.forEach(function (lobby) {
        nodes.push(lobbyRow(lobby));
      });
      return nodes;
    }

    function blockedSection() {
      if (checking) {
        return [
          h("div", { class: "group", text: T("lan.section_play") }),
          h("p", { class: "note lan-checking", data: { lanNote: "checking" }, text: T("lan.checking") })
        ];
      }
      var code = problem || (view.adapter ? "" : "no_adapter");
      return [
        h("div", { class: "group", text: T("lan.section_play") }),
        row("blocked", T("lan.error." + (code || "network")), "", [
          button("retry", T("lan.retry"), function () { browse(); })
        ], "lan-blocked")
      ];
    }

    // --- The lobby -------------------------------------------------------------------------------------------------

    function playerRow(player) {
      var tags = [];
      if (player.is_host) { tags.push(T("lan.tag_host")); }
      if (player.is_you) { tags.push(T("lan.tag_you")); }
      var title = player.name + (tags.length ? "  (" + tags.join(", ") + ")" : "");
      return h("div", { class: "row lan-player" + (player.ready ? " is-ready" : ""), data: { row: "player:" + player.slot } }, [
        h("div", { class: "k" }, [h("span", { text: title })]),
        h("div", { class: "ctl" }, [h("span", { class: "val lan-ready", text: T(player.ready ? "lan.ready" : "lan.not_ready") })])
      ]);
    }

    function lobbySection() {
      var lobby = view.lobby;
      var nodes = [h("div", { class: "group", text: T("lan.section_lobby") })];
      if (view.mode === "joining") {
        nodes.push(row("joining", T("lan.joining", { lobby: lobby.name }), T("lan.joining_detail"), [
          button("leave", T("common.cancel"), function () { quiet(call("lan_leave")); })
        ]));
        return nodes;
      }
      var status = lobby.is_host
        ? T("lan.hosting_detail", { address: view.adapter ? view.adapter.address : "" })
        : T("lan.member_detail", { host: lobby.host_name });
      nodes.push(h("h2", { class: "lan-lobby-name", text: lobby.name }));
      nodes.push(h("p", { class: "note", text: status }));
      nodes.push(h("p", { class: "note lan-count", text: T("lan.player_count", { players: lobby.players.length, max: lobby.max_players }) }));
      lobby.players.forEach(function (player) {
        nodes.push(playerRow(player));
      });
      if (lobby.refusals && lobby.refusals.length) {
        nodes.push(h("div", { class: "group", text: T("lan.refusals") }));
        lobby.refusals.forEach(function (refusal, index) {
          nodes.push(h("p", { class: "note lan-refusal", data: { row: "refusal:" + index },
            text: T("lan.refusal_line", { name: refusal.name, reason: refusalText(refusal.reason) }) }));
        });
      }
      var controls = [
        button("ready", T(lobby.local_ready ? "lan.unready" : "lan.set_ready"), function () {
          quiet(call("lan_set_ready", { ready: !lobby.local_ready }));
        }, { primary: !lobby.local_ready })
      ];
      var waiting = "";
      if (lobby.is_host) {
        waiting = lobby.start_blocker ? T("lan.blocker." + lobby.start_blocker) : T("lan.can_start");
        controls.push(button("start", T("lan.start"), function () { quiet(call("lan_start")); }, {
          primary: !lobby.start_blocker && lobby.local_ready, disabled: !!lobby.start_blocker || lobby.phase === "starting"
        }));
      } else {
        waiting = T("lan.wait_host");
      }
      controls.push(button("leave", T(lobby.is_host ? "lan.close_lobby" : "lan.leave"), function () {
        quiet(call("lan_leave"));
      }, { danger: true }));
      nodes.push(row("actions", lobby.phase === "starting" ? T("lan.starting") : waiting, "", controls, "lan-actions"));
      return nodes;
    }

    function startedSection() {
      var plan = view.plan || {};
      var names = (plan.peers || []).map(function (peer) {
        return T("lan.plan_peer", { name: peer.name, address: peer.address });
      });
      return [
        h("div", { class: "group", text: T("lan.section_lobby") }),
        h("div", { class: "lan-notice", data: { lanNote: "not-ready" } }, [
          h("strong", { text: T("lan.started_title") }),
          h("p", { text: T("lan.started_text") }),
          names.length ? h("p", { class: "lan-plan", text: T("lan.plan_players", { list: names.join(", ") }) }) : null
        ]),
        row("back", T("lan.back_to_list"), "", [
          button("back", T("lan.back"), function () { quiet(call("lan_leave")); }, { primary: true })
        ])
      ];
    }

    // --- Drawing ---------------------------------------------------------------------------------------------------

    function paint() {
      var key = focusKey();
      GT4.ui.clear(body);
      var nodes = networkSection();
      if (view.mode === "browsing") {
        nodes = nodes.concat(listSection());
      } else if (view.mode === "started") {
        nodes = nodes.concat(startedSection());
      } else if (inLobby()) {
        nodes = nodes.concat(lobbySection());
      } else {
        nodes = nodes.concat(blockedSection());
      }
      GT4.ui.append(body, nodes);
      restoreFocus(key);
      if (entering) {
        entering = false;
        if (GT4.enterAnimation) {
          GT4.enterAnimation(content);
        }
      }
    }

    function update(next) {
      if (!next || !document.contains(content)) {
        return;
      }
      if (next.mode !== "idle") {
        problem = "";
      }
      var noticeKey = next.notice ? JSON.stringify(next.notice) : "";
      if (noticeKey && noticeKey !== lastNotice) {
        GT4.ui.toast(noticeText(next.notice), true);
      }
      lastNotice = noticeKey;
      if (GT4.sameData && view && GT4.sameData(view, next)) {
        return;
      }
      view = next;
      GT4.cache.lan = next;
      paint();
    }

    function browse() {
      checking = true;
      if (view) {
        paint();
      }
      return GT4.backend.call("lan_browse", {}).then(function (next) {
        checking = false;
        update(next);
      }, function (err) {
        checking = false;
        var text = GT4.errorText ? GT4.errorText(err) : String(err);
        problem = text.indexOf("lan:") === 0 ? text.slice(4) : "network";
        // The view without a list: the reason and Try again.
        return quiet(call("lan_state"));
      });
    }

    // The tab was left (Settings draws another tab into a new content box): close the lobby list. A lobby stays open.
    var watch = root.setInterval(function () {
      if (!document.contains(content)) {
        root.clearInterval(watch);
        if (mounted && mounted.content === content) {
          mounted = null;
        }
        GT4.backend.call("lan_stop", {}).catch(function () {});
      }
    }, 1000);

    mounted = { content: content, update: update };
    host.hints([]);
    host.entry(function () {
      return body.querySelector("button:not([disabled]), [data-focusable]:not([aria-disabled=\"true\"])");
    });

    GT4.cache = GT4.cache || {};
    if (GT4.cache.lan) {
      view = GT4.cache.lan;
      paint();
    }
    var cancelLoading = GT4.loadingLater ? GT4.loadingLater(body, function () { return !!view; }) : function () {};
    return GT4.backend.call("lan_state", {}).then(function (first) {
      cancelLoading();
      update(first);
      if (!inLobby()) {
        return browse();
      }
    }, function (err) {
      cancelLoading();
      GT4.ui.toast(errorText(err), true);
    });
  };
})(window);
