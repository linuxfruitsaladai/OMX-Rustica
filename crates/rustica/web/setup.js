(function () {
  "use strict";

  var $ = function (selector, root) { return (root || document).querySelector(selector); };
  var $$ = function (selector, root) { return Array.prototype.slice.call((root || document).querySelectorAll(selector)); };

  var LOCAL_DEFAULTS = {
    ollama: "http://127.0.0.1:11434/v1",
    lmstudio: "http://127.0.0.1:1234/v1",
    lemonade: "http://127.0.0.1:13305/api/v1",
    custom: "http://127.0.0.1:8080/v1"
  };

  var CLOUD_DEFAULTS = {
    openai: "https://api.openai.com/v1",
    anthropic: "https://api.anthropic.com/v1",
    gemini: "https://generativelanguage.googleapis.com/v1beta",
    custom: "http://127.0.0.1:8080/v1"
  };

  var LOCAL_LABELS = {
    ollama: "Ollama",
    lmstudio: "LM Studio",
    lemonade: "Lemonade",
    custom: "Local OpenAI-compatible server"
  };

  var CLOUD_LABELS = {
    openai: "OpenAI",
    anthropic: "Anthropic",
    gemini: "Google Gemini",
    custom: "Custom OpenAI-compatible service"
  };

  var MODE_LABELS = { speed: "Speed", balanced: "Balanced", quality: "Quality" };

  var state = {
    screen: "welcome",
    method: "",
    providerType: "ollama",
    providerBase: LOCAL_DEFAULTS.ollama,
    apiKey: "",
    model: "",
    embeddingModel: "",
    models: [],
    scanStarted: false,
    searxngUrl: "http://127.0.0.1:8080",
    searchVerified: false,
    mode: "balanced",
    uploads: true,
    widgets: true,
    media: true,
    instructions: ""
  };

  function api(path, options) {
    var init = options || {};
    init.headers = Object.assign({ "Content-Type": "application/json" }, init.headers || {});
    return fetch(path, init).then(function (response) {
      return response.text().then(function (text) {
        var data = {};
        try { data = text ? JSON.parse(text) : {}; } catch (error) { data = {}; }
        if (!response.ok) {
          var message = data.error || data.detail || data.message || ("The server returned status " + response.status + ".");
          if (typeof message !== "string") { message = JSON.stringify(message); }
          throw new Error(message);
        }
        return data;
      });
    });
  }

  function setError(message) {
    var banner = $("#setup-error");
    if (!message) {
      banner.hidden = true;
      banner.textContent = "";
      return;
    }
    banner.textContent = message;
    banner.hidden = false;
    banner.scrollIntoView({ block: "nearest", behavior: "smooth" });
  }

  function setHint(element, message, kind) {
    element.textContent = message;
    element.classList.remove("is-good", "is-bad");
    if (kind) { element.classList.add(kind); }
  }

  function setBusy(button, busy, busyLabel) {
    if (busy) {
      button.dataset.originalLabel = button.textContent;
      button.textContent = busyLabel || "Working…";
      button.disabled = true;
    } else {
      button.textContent = button.dataset.originalLabel || button.textContent;
      button.disabled = false;
    }
  }

  function showStep(name) {
    state.screen = name;
    $$(".setup-screen").forEach(function (screen) {
      screen.hidden = screen.getAttribute("data-screen") !== name;
    });
    var order = ["ai", "search", "prefs"];
    var activeIndex = order.indexOf(name);
    $$("#setup-progress li").forEach(function (item, index) {
      item.classList.toggle("is-active", index === activeIndex);
      item.classList.toggle("is-done", name === "done" || index < activeIndex);
    });
    var card = $(".setup-card");
    if (card) { card.scrollIntoView({ block: "start", behavior: "smooth" }); }
    window.scrollTo({ top: 0, behavior: "smooth" });
  }

  function updateProviderFields() {
    var isLocal = state.method === "local";
    $("#local-panel").hidden = !isLocal;
    $("#cloud-panel").hidden = isLocal;
    if (isLocal) {
      $("#local-type").value = state.providerType;
      $("#local-base-url").value = state.providerBase;
    } else {
      $("#cloud-type").value = state.providerType;
      $("#cloud-base-url").value = state.providerBase;
    }
  }

  function setMethod(method) {
    state.method = method;
    $$("#method-choice .choice-card").forEach(function (card) {
      card.classList.toggle("is-selected", card.getAttribute("data-method") === method);
    });
    if (method === "local") {
      if (!state.scanStarted) {
        state.providerType = "ollama";
        state.providerBase = LOCAL_DEFAULTS.ollama;
        state.apiKey = "";
        state.model = "";
        state.embeddingModel = "";
      }
    } else {
      if (state.providerType === "ollama" || state.providerType === "lmstudio" || state.providerType === "lemonade") {
        state.providerType = "openai";
      }
      state.providerBase = CLOUD_DEFAULTS[state.providerType] || CLOUD_DEFAULTS.openai;
      state.apiKey = $("#cloud-key").value.trim();
      state.model = "";
      state.embeddingModel = "";
      state.models = [];
      renderModels();
      $("#model-panel").hidden = true;
    }
    updateProviderFields();
    setError("");
    if (method === "local") {
      if (!state.scanStarted) {
        state.scanStarted = true;
        scanLocal();
      }
    }
  }

  function modeLabel(type, method) {
    if (method === "local") { return LOCAL_LABELS[type] || "Local model"; }
    return CLOUD_LABELS[type] || "Cloud model";
  }

  function providerChoiceNotice(element, message, kind) {
    setHint(element, message, kind);
  }

  function looksLikeEmbedding(model) {
    var value = model.toLowerCase();
    return value.indexOf("embed") !== -1 || value.indexOf("bge") !== -1 || value.indexOf("e5-") !== -1 || value.indexOf("nomic") !== -1;
  }

  function embeddingCandidates(models) {
    return models.filter(looksLikeEmbedding);
  }

  function option(value, label, selected) {
    var item = document.createElement("option");
    item.value = value;
    item.textContent = label;
    item.selected = selected;
    return item;
  }

  function renderModels() {
    var modelSelect = $("#model-select");
    var embeddingSelect = $("#embedding-select");
    modelSelect.textContent = "";
    embeddingSelect.textContent = "";
    embeddingSelect.appendChild(option("", "Simple ranking (works everywhere)", !state.embeddingModel));

    if (!state.models.length) {
      modelSelect.appendChild(option("", "Connect a server to see models", true));
      $("#model-panel").hidden = true;
      return;
    }

    state.models.forEach(function (model) {
      modelSelect.appendChild(option(model, model, model === state.model));
    });
    var embeddingChoices = embeddingCandidates(state.models);
    embeddingChoices.forEach(function (model) {
      embeddingSelect.appendChild(option(model, model, model === state.embeddingModel));
    });
    if (state.embeddingModel && embeddingChoices.indexOf(state.embeddingModel) === -1) {
      embeddingSelect.appendChild(option(state.embeddingModel, state.embeddingModel, true));
    }
    $("#model-panel").hidden = false;
  }

  function useDetected(item) {
    state.providerType = item.type;
    state.providerBase = item.base_url;
    state.apiKey = "";
    state.models = Array.isArray(item.models) ? item.models.slice() : [];
    state.model = state.models[0] || "";
    var embeddings = embeddingCandidates(state.models);
    state.embeddingModel = embeddings[0] || "";
    updateProviderFields();
    renderModels();
    var notice = $("#detect-status");
    setHint(notice, "Found " + item.name + " with " + state.models.length + " model" + (state.models.length === 1 ? "" : "s") + ". Pick one below.", "is-good");
    if (state.models.length) { $("#model-select").focus(); }
  }

  function renderDetected(found) {
    var list = $("#detected-list");
    list.textContent = "";
    if (!found.length) { return; }
    found.forEach(function (item) {
      var row = document.createElement("div");
      row.className = "detected-provider";
      var info = document.createElement("div");
      var title = document.createElement("strong");
      title.textContent = item.name;
      var detail = document.createElement("small");
      detail.textContent = item.base_url + " · " + item.models.length + " model" + (item.models.length === 1 ? "" : "s");
      info.appendChild(title);
      info.appendChild(detail);
      var button = document.createElement("button");
      button.type = "button";
      button.className = "secondary-button";
      button.textContent = "Use this";
      button.addEventListener("click", function () { useDetected(item); });
      row.appendChild(info);
      row.appendChild(button);
      list.appendChild(row);
    });
  }

  function scanLocal() {
    var notice = $("#detect-status");
    var list = $("#detected-list");
    setHint(notice, "Looking for Ollama, LM Studio and Lemonade…");
    list.textContent = "";
    setBusy($("#scan-local"), true, "Scanning…");
    api("/api/setup/detect", { method: "POST", body: "{}" }).then(function (data) {
      var found = Array.isArray(data.found) ? data.found : [];
      renderDetected(found);
      if (found.length) {
        useDetected(found[0]);
      } else {
        setHint(notice, "No local model app answered. If you just installed one, start it and press Scan again.", "is-bad");
        $("#local-help").open = true;
        $("#model-panel").hidden = true;
      }
    }).catch(function (error) {
      setHint(notice, "The scan could not finish: " + error.message, "is-bad");
    }).then(function () {
      setBusy($("#scan-local"), false);
    });
  }

  function currentBaseInput() {
    return state.method === "local" ? $("#local-base-url") : $("#cloud-base-url");
  }

  function connectModels(source) {
    var button = source === "local" ? $("#local-connect") : $("#cloud-connect");
    var notice = source === "local" ? $("#local-connect-status") : $("#cloud-connect-status");
    var base = currentBaseInput().value.trim();
    var type = source === "local" ? $("#local-type").value : $("#cloud-type").value;
    if (base.indexOf("http://") !== 0 && base.indexOf("https://") !== 0) {
      setHint(notice, "The address needs to start with http:// or https://.", "is-bad");
      return;
    }
    var key = source === "local" ? "" : $("#cloud-key").value.trim();
    if (source === "cloud" && !key && type !== "custom") {
      setHint(notice, "Paste your API key first. It stays on this computer.", "is-bad");
      $("#cloud-key").focus();
      return;
    }
    state.method = source;
    state.providerType = type;
    state.providerBase = base.replace(/\/+$/, "");
    state.apiKey = key;
    setHint(notice, "Connecting…");
    setBusy(button, true, "Connecting…");
    api("/api/setup/models", {
      method: "POST",
      body: JSON.stringify({ type: type, base_url: state.providerBase, api_key: key })
    }).then(function (data) {
      state.models = Array.isArray(data.models) ? data.models : [];
      if (!state.models.length) { throw new Error("The server answered but did not list any models."); }
      if (!state.model || state.models.indexOf(state.model) === -1) { state.model = state.models[0]; }
      var embeddings = Array.isArray(data.embedding_models) ? data.embedding_models : embeddingCandidates(state.models);
      if (embeddings.length && !state.embeddingModel) { state.embeddingModel = embeddings[0]; }
      renderModels();
      setHint(notice, "Connected. Found " + state.models.length + " model" + (state.models.length === 1 ? "" : "s") + ". Pick one below.", "is-good");
      $("#model-select").focus();
    }).catch(function (error) {
      setHint(notice, "Could not connect: " + error.message, "is-bad");
    }).then(function () {
      setBusy(button, false);
    });
  }

  function validateAiStep() {
    if (!state.method) { return "First choose whether the AI runs on this computer or in the cloud."; }
    var base = currentBaseInput().value.trim();
    if (base.indexOf("http://") !== 0 && base.indexOf("https://") !== 0) { return "The model server address needs to start with http:// or https://."; }
    state.providerBase = base.replace(/\/+$/, "");
    state.providerType = state.method === "local" ? $("#local-type").value : $("#cloud-type").value;
    state.apiKey = state.method === "local" ? "" : $("#cloud-key").value.trim();
    if (state.method === "cloud" && !state.apiKey && state.providerType !== "custom") { return "Paste your API key so Rustica can reach the cloud service."; }
    if (!$("#model-select").value) { return "Pick a chat model. If no models are listed, press Find models first."; }
    state.model = $("#model-select").value;
    state.embeddingModel = $("#embedding-select").value;
    return "";
  }

  function updateSearchField() {
    var input = $("#searxng-url");
    if (!input.value) { input.value = state.searxngUrl; }
  }

  function testSearch() {
    var input = $("#searxng-url");
    var notice = $("#search-status");
    var url = input.value.trim().replace(/\/+$/, "");
    if (url.indexOf("http://") !== 0 && url.indexOf("https://") !== 0) {
      setHint(notice, "The SearXNG address needs to start with http:// or https://.", "is-bad");
      return;
    }
    state.searxngUrl = url;
    setHint(notice, "Testing the search service…");
    setBusy($("#test-search"), true, "Testing…");
    api("/api/setup/search", { method: "POST", body: JSON.stringify({ searxng_url: url }) }).then(function (data) {
      state.searchVerified = true;
      setHint(notice, "Search works. A test search returned " + data.results + " result" + (data.results === 1 ? "" : "s") + ".", "is-good");
    }).catch(function (error) {
      state.searchVerified = false;
      setHint(notice, "Search could not connect: " + error.message, "is-bad");
      $("#search-later").checked = false;
    }).then(function () {
      setBusy($("#test-search"), false);
    });
  }

  function validateSearchStep() {
    var url = $("#searxng-url").value.trim().replace(/\/+$/, "");
    if (url.indexOf("http://") !== 0 && url.indexOf("https://") !== 0) { return "Enter the SearXNG address, starting with http:// or https://."; }
    state.searxngUrl = url;
    if (!state.searchVerified && !$("#search-later").checked) { return "Press Test search to make sure it works, or tick the box saying you will finish search later."; }
    return "";
  }

  function updateModes() {
    $$("#mode-choice .choice-card").forEach(function (card) {
      card.classList.toggle("is-selected", card.getAttribute("data-mode") === state.mode);
    });
  }

  function featureLabel(enabled) { return enabled ? "On" : "Off"; }

  function updateReview() {
    state.instructions = $("#pref-instructions").value.trim();
    state.uploads = $("#pref-uploads").checked;
    state.widgets = $("#pref-widgets").checked;
    state.media = $("#pref-media").checked;
    var review = $("#setup-review");
    review.textContent = "";
    var title = document.createElement("h3");
    title.textContent = "Review";
    review.appendChild(title);
    var list = document.createElement("ul");
    var rows = [
      ["AI runs", state.method === "local" ? "On this computer" : "In the cloud"],
      ["Model", modeLabel(state.providerType, state.method)],
      ["Chat model", state.model || "Not selected"],
      ["Search", state.searchVerified ? "SearXNG connected" : (state.searxngUrl || "Not connected")],
      ["Answer depth", MODE_LABELS[state.mode] || state.mode],
      ["Images and videos", featureLabel(state.media)],
      ["Document uploads", featureLabel(state.uploads)],
      ["Widgets", featureLabel(state.widgets)]
    ];
    rows.forEach(function (row) {
      var item = document.createElement("li");
      var label = document.createElement("span");
      label.textContent = row[0];
      var value = document.createElement("strong");
      value.textContent = row[1];
      item.appendChild(label);
      item.appendChild(value);
      list.appendChild(item);
    });
    review.appendChild(list);
  }

  function finishSetup() {
    var problem = validateAiStep();
    if (problem) { showStep("ai"); setError(problem); return; }
    var searchProblem = validateSearchStep();
    if (searchProblem) { showStep("search"); setError(searchProblem); return; }
    updateReview();
    var button = $("#finish-setup");
    setError("");
    setBusy(button, true, "Saving…");
    api("/api/setup/complete", {
      method: "POST",
      body: JSON.stringify({
        provider: {
          type: state.providerType,
          base_url: state.providerBase,
          api_key: state.apiKey,
          model: state.model,
          embedding_model: state.embeddingModel || null
        },
        searxng_url: state.searxngUrl,
        mode: state.mode,
        uploads: $("#pref-uploads").checked,
        widgets: $("#pref-widgets").checked,
        media: $("#pref-media").checked,
        system_instructions: $("#pref-instructions").value.trim()
      })
    }).then(function (data) {
      $("#saved-path").textContent = "Settings saved to " + data.config_path;
      showStep("done");
      setError("");
    }).catch(function (error) {
      setError("Rustica could not save the setup: " + error.message);
    }).then(function () {
      setBusy(button, false);
    });
  }

  function bindEvents() {
    $(".setup-next").addEventListener("click", function () { showStep("ai"); });

    $$("#method-choice .choice-card").forEach(function (card) {
      card.addEventListener("click", function () { setMethod(card.getAttribute("data-method")); });
    });

    $("#local-type").addEventListener("change", function (event) {
      state.providerType = event.target.value;
      state.providerBase = LOCAL_DEFAULTS[state.providerType] || LOCAL_DEFAULTS.custom;
      $("#local-base-url").value = state.providerBase;
      state.models = [];
      state.model = "";
      state.embeddingModel = "";
      renderModels();
      setHint($("#local-connect-status"), "Press Find models to check this server.");
    });

    $("#cloud-type").addEventListener("change", function (event) {
      state.providerType = event.target.value;
      state.providerBase = CLOUD_DEFAULTS[state.providerType] || CLOUD_DEFAULTS.custom;
      $("#cloud-base-url").value = state.providerBase;
      state.models = [];
      state.model = "";
      state.embeddingModel = "";
      renderModels();
      setHint($("#cloud-connect-status"), "Enter your key, then check the connection.");
    });

    $("#scan-local").addEventListener("click", scanLocal);
    $("#local-connect").addEventListener("click", function () { connectModels("local"); });
    $("#cloud-connect").addEventListener("click", function () { connectModels("cloud"); });

    $("#toggle-key").addEventListener("click", function () {
      var input = $("#cloud-key");
      var show = input.type === "password";
      input.type = show ? "text" : "password";
      $("#toggle-key").textContent = show ? "Hide" : "Show";
    });

    $("#model-select").addEventListener("change", function (event) { state.model = event.target.value; });
    $("#embedding-select").addEventListener("change", function (event) { state.embeddingModel = event.target.value; });

    $("#ai-next").addEventListener("click", function () {
      var problem = validateAiStep();
      if (problem) { setError(problem); return; }
      setError("");
      updateSearchField();
      showStep("search");
    });

    $("#test-search").addEventListener("click", testSearch);
    $("#searxng-url").addEventListener("input", function () { state.searchVerified = false; });
    $("#search-later").addEventListener("change", function () { setError(""); });

    $("#search-next").addEventListener("click", function () {
      var problem = validateSearchStep();
      if (problem) { setError(problem); return; }
      setError("");
      updateReview();
      showStep("prefs");
    });

    $$("#mode-choice .choice-card").forEach(function (card) {
      card.addEventListener("click", function () {
        state.mode = card.getAttribute("data-mode");
        updateModes();
      });
    });

    $$("[data-back]").forEach(function (button) {
      button.addEventListener("click", function () {
        setError("");
        showStep(button.getAttribute("data-back"));
        if (button.getAttribute("data-back") === "prefs") { updateReview(); }
      });
    });

    $("#pref-uploads").addEventListener("change", updateReview);
    $("#pref-widgets").addEventListener("change", updateReview);
    $("#pref-media").addEventListener("change", updateReview);
    $("#pref-instructions").addEventListener("input", function () { state.instructions = $("#pref-instructions").value.trim(); });
    $("#finish-setup").addEventListener("click", finishSetup);
  }

  function loadStatus() {
    api("/api/setup/status").then(function (data) {
      if (data.searxng_url) {
        state.searxngUrl = data.searxng_url;
        $("#searxng-url").value = data.searxng_url;
      }
      if (data.mode) { state.mode = data.mode; updateModes(); }
      if (typeof data.uploads === "boolean") { $("#pref-uploads").checked = data.uploads; }
      if (typeof data.widgets === "boolean") { $("#pref-widgets").checked = data.widgets; }
      if (typeof data.media === "boolean") { $("#pref-media").checked = data.media; }
    }).catch(function (error) {
      setError("Could not read Rustica’s current settings: " + error.message);
    });
  }

  document.addEventListener("DOMContentLoaded", function () {
    bindEvents();
    updateModes();
    loadStatus();
  });
})();
