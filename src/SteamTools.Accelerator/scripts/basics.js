// ==UserScript==
// @name         SteamTools 基础脚本示例
// @namespace    https://steampp.net
// @version      1.0.0
// @description  演示网络加速器的响应脚本注入能力
// @author       SteamTools
// @match        *://steamcommunity.com/*
// @exclude      *://steamcommunity.com/chat/*
// @grant        none
// ==/UserScript==

(function () {
  'use strict';
  document.documentElement.dataset.steamtoolsAccelerated = 'true';
})();
