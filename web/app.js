(() => {
  const header = document.querySelector(".site-header");
  const updateHeader = () => {
    if (!header) return;
    header.classList.toggle("is-scrolled", window.scrollY > 28);
  };
  updateHeader();
  window.addEventListener("scroll", updateHeader, { passive: true });

  // Live demo video play overlay
  const demoPlayers = Array.from(document.querySelectorAll("[data-demo-player]"));
  demoPlayers.forEach((stage) => {
    const video = stage.querySelector("video");
    const playBtn = stage.querySelector("[data-demo-play]");
    if (!video || !playBtn) return;

    // Progressive enhancement: hide duplicate native bar until user starts playback
    video.controls = false;

    const markStarted = () => {
      video.controls = true;
      stage.classList.add("is-started");
    };
    const markIdle = () => {
      video.controls = false;
      stage.classList.remove("is-started");
    };

    playBtn.addEventListener("click", () => {
      markStarted();
      const promise = video.play();
      if (promise && typeof promise.catch === "function") {
        promise.catch(() => {
          video.controls = true;
        });
      }
      video.focus({ preventScroll: true });
    });

    video.addEventListener("play", markStarted);
    video.addEventListener("ended", markIdle);
  });

  // Segmented gallery tabs
  const galleryTabs = Array.from(document.querySelectorAll("[data-shot-tab]"));
  const galleryImg = document.getElementById("gallery-image");
  const galleryDesc = document.getElementById("gallery-desc");
  let activeGalleryIndex = Math.max(
    0,
    galleryTabs.findIndex((t) => t.getAttribute("aria-selected") === "true")
  );

  const selectGalleryTab = (index, animate = true) => {
    if (!galleryTabs.length) return;
    const clamped = ((index % galleryTabs.length) + galleryTabs.length) % galleryTabs.length;
    activeGalleryIndex = clamped;
    const tab = galleryTabs[clamped];
    galleryTabs.forEach((t, i) => t.setAttribute("aria-selected", String(i === clamped)));
    if (!galleryImg || !galleryDesc || !tab) return;
    const nextSrc = tab.getAttribute("data-src");
    const nextAlt = tab.getAttribute("data-alt");
    const nextDesc = tab.getAttribute("data-desc");
    if (nextSrc && galleryImg.getAttribute("src") !== nextSrc) {
      if (animate) {
        galleryImg.classList.add("is-fading");
        const finish = () => galleryImg.classList.remove("is-fading");
        galleryImg.addEventListener("load", finish, { once: true });
        galleryImg.setAttribute("src", nextSrc);
        window.setTimeout(finish, 260);
      } else {
        galleryImg.setAttribute("src", nextSrc);
      }
      if (nextAlt) galleryImg.setAttribute("alt", nextAlt);
    }
    if (nextDesc) galleryDesc.textContent = nextDesc;
  };

  galleryTabs.forEach((tab, idx) => {
    tab.addEventListener("click", () => selectGalleryTab(idx, true));
  });

  // Click-to-zoom lightbox for all screenshots & architecture diagrams
  const lightbox = document.getElementById("lightbox");
  const lightboxStage = document.getElementById("lightbox-stage");
  const lightboxImg = document.getElementById("lightbox-img");
  const lightboxCaption = document.getElementById("lightbox-caption");
  const lightboxHint = document.getElementById("lightbox-hint");
  const lightboxOpenLink = document.getElementById("lightbox-open");
  const zoomLabel = lightbox ? lightbox.querySelector(".lightbox-zoom-label") : null;
  const prevBtn = lightbox ? lightbox.querySelector(".lightbox-prev") : null;
  const nextBtn = lightbox ? lightbox.querySelector(".lightbox-next") : null;

  if (lightbox && lightboxStage && lightboxImg) {
    let scale = 1;
    let tx = 0;
    let ty = 0;
    let galleryMode = false;
    let lastTrigger = null;
    let dragging = false;
    let dragMoved = false;
    let startX = 0;
    let startY = 0;
    let originTx = 0;
    let originTy = 0;

    const applyTransform = () => {
      if (scale <= 1.01) {
        scale = 1;
        tx = 0;
        ty = 0;
      }
      lightboxImg.style.transform = `translate3d(${tx}px, ${ty}px, 0) scale(${scale})`;
      lightboxImg.classList.toggle("is-zoomed", scale > 1.01);
      if (zoomLabel) zoomLabel.textContent = `${Math.round(scale * 100)}%`;
    };

    const resetZoom = () => {
      scale = 1;
      tx = 0;
      ty = 0;
      applyTransform();
    };

    const setScale = (nextScale) => {
      const clamped = Math.min(4, Math.max(1, nextScale));
      if (clamped === 1) {
        tx = 0;
        ty = 0;
      } else if (scale > 0) {
        const ratio = clamped / scale;
        tx *= ratio;
        ty *= ratio;
      }
      scale = clamped;
      applyTransform();
    };

    const showMedia = ({ src, alt, caption, surface }) => {
      resetZoom();
      lightboxImg.setAttribute("src", src || "");
      lightboxImg.setAttribute("alt", alt || "");
      if (surface === "light") {
        lightboxImg.setAttribute("data-surface", "light");
      } else {
        lightboxImg.removeAttribute("data-surface");
      }
      if (lightboxCaption) lightboxCaption.textContent = caption || alt || "";
      if (lightboxOpenLink) lightboxOpenLink.setAttribute("href", src || "#");
    };

    const showGalleryItem = (index) => {
      if (!galleryTabs.length) return;
      selectGalleryTab(index, false);
      const tab = galleryTabs[activeGalleryIndex];
      if (!tab) return;
      const label = (tab.textContent || "").trim();
      const desc = tab.getAttribute("data-desc") || "";
      const counter = `${activeGalleryIndex + 1} / ${galleryTabs.length}`;
      showMedia({
        src: tab.getAttribute("data-src") || "",
        alt: tab.getAttribute("data-alt") || label,
        caption: label ? `${label} (${counter}) — ${desc}` : desc,
        surface: "dark",
      });
    };

    const openLightbox = (trigger) => {
      demoPlayers.forEach((stage) => {
        const video = stage.querySelector("video");
        if (video && !video.paused) video.pause();
      });
      lastTrigger = trigger;
      galleryMode = trigger.getAttribute("data-zoom-gallery") === "true";
      if (prevBtn) prevBtn.hidden = !galleryMode || galleryTabs.length < 2;
      if (nextBtn) nextBtn.hidden = !galleryMode || galleryTabs.length < 2;
      if (lightboxHint) {
        lightboxHint.textContent = galleryMode
          ? lightboxHint.getAttribute("data-hint-gallery") || ""
          : lightboxHint.getAttribute("data-hint-single") || "";
      }
      if (galleryMode) {
        showGalleryItem(activeGalleryIndex);
      } else {
        const img = trigger.querySelector("img");
        showMedia({
          src: trigger.getAttribute("data-zoom-src") || (img && img.getAttribute("src")) || "",
          alt: trigger.getAttribute("data-zoom-alt") || (img && img.getAttribute("alt")) || "",
          caption: trigger.getAttribute("data-zoom-caption") || (img && img.getAttribute("alt")) || "",
          surface: trigger.getAttribute("data-zoom-surface") || "dark",
        });
      }
      lightbox.classList.add("is-open");
      lightbox.setAttribute("aria-hidden", "false");
      document.body.classList.add("lightbox-open");
    };

    const closeLightbox = () => {
      if (!lightbox.classList.contains("is-open")) return;
      lightbox.classList.remove("is-open");
      lightbox.setAttribute("aria-hidden", "true");
      document.body.classList.remove("lightbox-open");
      dragging = false;
      lightboxImg.classList.remove("is-dragging");
      resetZoom();
      if (lastTrigger && typeof lastTrigger.focus === "function") {
        lastTrigger.focus({ preventScroll: true });
      }
    };

    const triggers = document.querySelectorAll("[data-zoom-src], [data-zoom-gallery]");
    triggers.forEach((trigger) => {
      trigger.addEventListener("click", () => openLightbox(trigger));
      trigger.addEventListener("keydown", (event) => {
        if (event.key === "Enter" || event.key === " ") {
          event.preventDefault();
          openLightbox(trigger);
        }
      });
    });

    lightbox.addEventListener("click", (event) => {
      const btn = event.target.closest("[data-lb-act]");
      if (btn) {
        const act = btn.getAttribute("data-lb-act");
        if (act === "close") closeLightbox();
        else if (act === "in") setScale(scale * 1.35);
        else if (act === "out") setScale(scale / 1.35);
        else if (act === "fit") resetZoom();
        else if (act === "prev" && galleryMode) showGalleryItem(activeGalleryIndex - 1);
        else if (act === "next" && galleryMode) showGalleryItem(activeGalleryIndex + 1);
        return;
      }
      if (event.target === lightbox || event.target === lightboxStage) {
        closeLightbox();
      }
    });

    lightboxImg.addEventListener("dblclick", (event) => {
      event.preventDefault();
      if (scale > 1.05) {
        resetZoom();
      } else {
        setScale(2);
      }
    });

    lightboxImg.addEventListener("click", (event) => {
      event.stopPropagation();
      dragMoved = false;
    });

    lightboxStage.addEventListener(
      "wheel",
      (event) => {
        if (!lightbox.classList.contains("is-open")) return;
        event.preventDefault();
        const factor = Math.exp(-event.deltaY * 0.0022);
        setScale(scale * factor);
      },
      { passive: false }
    );

    lightboxImg.addEventListener("pointerdown", (event) => {
      if (scale <= 1.05 || event.button !== 0) return;
      dragging = true;
      dragMoved = false;
      startX = event.clientX;
      startY = event.clientY;
      originTx = tx;
      originTy = ty;
      lightboxImg.classList.add("is-dragging");
      if (typeof lightboxImg.setPointerCapture === "function") {
        lightboxImg.setPointerCapture(event.pointerId);
      }
    });

    lightboxImg.addEventListener("pointermove", (event) => {
      if (!dragging) return;
      const dx = event.clientX - startX;
      const dy = event.clientY - startY;
      if (Math.abs(dx) > 4 || Math.abs(dy) > 4) dragMoved = true;
      tx = originTx + dx;
      ty = originTy + dy;
      applyTransform();
    });

    const endDrag = () => {
      if (!dragging) return;
      dragging = false;
      lightboxImg.classList.remove("is-dragging");
    };
    lightboxImg.addEventListener("pointerup", endDrag);
    lightboxImg.addEventListener("pointercancel", endDrag);

    window.addEventListener("keydown", (event) => {
      if (!lightbox.classList.contains("is-open")) return;
      if (event.key === "Escape") closeLightbox();
      else if (event.key === "ArrowLeft" && galleryMode) showGalleryItem(activeGalleryIndex - 1);
      else if (event.key === "ArrowRight" && galleryMode) showGalleryItem(activeGalleryIndex + 1);
      else if (event.key === "+" || event.key === "=") setScale(scale * 1.3);
      else if (event.key === "-") setScale(scale / 1.3);
      else if (event.key === "0") resetZoom();
    });
  }

  // One-click citation copy buttons
  const copyButtons = Array.from(document.querySelectorAll("[data-copy-target]"));
  const copyTextToClipboard = async (text) => {
    if (navigator.clipboard && typeof navigator.clipboard.writeText === "function") {
      try {
        await navigator.clipboard.writeText(text);
        return true;
      } catch (_) {
        // Fallback below for restricted contexts
      }
    }
    const textarea = document.createElement("textarea");
    textarea.value = text;
    textarea.setAttribute("readonly", "");
    textarea.style.position = "fixed";
    textarea.style.opacity = "0";
    textarea.style.pointerEvents = "none";
    document.body.appendChild(textarea);
    textarea.select();
    let ok = false;
    try {
      ok = document.execCommand("copy");
    } catch (_) {
      ok = false;
    }
    document.body.removeChild(textarea);
    return ok;
  };

  copyButtons.forEach((button) => {
    let resetTimer = null;
    button.addEventListener("click", async () => {
      const targetId = button.getAttribute("data-copy-target");
      const targetEl = targetId ? document.getElementById(targetId) : null;
      const text = targetEl ? (targetEl.textContent || "").trim() : "";
      if (!text) return;
      const copied = await copyTextToClipboard(text);
      if (!copied) return;
      const labelEl = button.querySelector("[data-copy-label]") || button;
      const defaultLabel = button.getAttribute("data-label-default") || labelEl.textContent || "";
      const copiedLabel = button.getAttribute("data-label-copied") || "Copied";
      button.classList.add("is-copied");
      labelEl.textContent = copiedLabel;
      if (resetTimer) window.clearTimeout(resetTimer);
      resetTimer = window.setTimeout(() => {
        button.classList.remove("is-copied");
        labelEl.textContent = defaultLabel;
        resetTimer = null;
      }, 1800);
    });
  });
})();
