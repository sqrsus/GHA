// ==UserScript==
// @name         基础脚本示例
// @namespace    https://example.com/accelerator
// @version      1.0.0
// @description  演示网络加速器的响应脚本注入能力
// @author       Accelerator
// @match        *://github.com/*
// @exclude      *://github.com/login/*
// @grant        none
// ==/UserScript==

(function () {
  'use strict';
  document.documentElement.dataset.accelerated = 'true';
})();
