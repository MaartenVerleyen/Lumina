import { useState, useEffect, useMemo, useRef, useCallback } from "react";
import { ALBUM_SKIPPED_EVENT, ALL_PHOTOS, allPhotosServerOf, allPhotosTrashLibraries, call, callLocal, folderOnThisPc, inDesktopApp, openLibraryIsAll, openLibraryServer, MOVE_SKIPPED_EVENT, UNREACHABLE_EVENT, OPEN_ADMIN_EVENT, openLibraryIsLocal, READ_ONLY_EVENT, subscribeLocal } from "./api";
import { join, pictureDir, platform } from "./api/platform";
import { useVirtualizer } from "@tanstack/react-virtual";
import { useLibraryState } from "./hooks/useLibraryState";
import { useKeyboardShortcuts } from "./hooks/useKeyboardShortcuts";
import { diskPathOf } from "./utils/rawPairs";
import TopHeaderBar from "./components/layout/TopHeaderBar";
import LeftSidebar from "./components/layout/LeftSidebar";
import RightInspector from "./components/layout/RightInspector";
import BottomStatusBar from "./components/layout/BottomStatusBar";
import ToastStack from "./components/layout/ToastStack";
import PhotoToolbar from "./components/layout/PhotoToolbar";
import ExportModal from "./components/modals/ExportModal";
import CollectionsView from "./components/views/CollectionsView";
import PeopleSidebar from "./components/layout/PeopleSidebar";
import ProfilePicturePicker from "./components/modals/ProfilePicturePicker";
import CommandPalette from "./components/modals/CommandPalette";
import { usePhotoDrag, DropTarget } from "./hooks/usePhotoDrag";
import {
  PhotoContextMenu,
  FolderContextMenu,
  ContextMenuPosition,
} from "./components/layout/ContextMenu";
import TimelineDrawer from "./components/views/TimelineDrawer";
import CompareView from "./components/views/CompareView";
import VirtualPhotoGrid, { SQUARE_FOOTER_HEIGHT } from "./components/views/VirtualPhotoGrid";
import {
  buildJustifiedLayout,
  buildSquareLayout,
  monthKeyOf,
  monthLabel,
  sameLayoutPhotos,
  verticalNeighbor,
  type GridLayout,
} from "./utils/gridLayout";
import { sameDeps } from "./utils/photoChanges";
import BulkActionDock from "./components/modals/BulkActionDock";
import CommitModal from "./components/modals/CommitModal";
import HealthXmpModal from "./components/modals/HealthXmpModal";
import LoupeModal from "./components/modals/LoupeModal";
import OperationProgressModal from "./components/modals/OperationProgressModal";
import AiBatchReportModal from "./components/modals/AiBatchReportModal";
import SessionLogModal from "./components/modals/SessionLogModal";
import WelcomeTour from "./components/modals/WelcomeTour";
import { useWelcomeTour } from "./hooks/useWelcomeTour";
import FaceMatchReviewModal, { UNKNOWN_FACES } from "./components/modals/FaceMatchReviewModal";
import { PhotoItem } from "./types/lumina";
import { FolderOpen, Loader2 } from "lucide-react";
import { usePaneLayout } from "./app/usePaneLayout";
import { useWindowFileDrop } from "./app/useWindowFileDrop";
import { useClientMode } from "./app/useClientMode";
import { useAppKeys } from "./app/useAppKeys";
import { useCloseBehaviour } from "./app/useCloseBehaviour";
import { backgroundJobsOf } from "./app/backgroundJobs";
import { useSearchSuggestions } from "./app/useSearchSuggestions";
import { buildPaletteActions } from "./app/paletteActions";
import FilterBar from "./components/layout/FilterBar";
import ResultBanners from "./components/layout/ResultBanners";
import DragGhost from "./components/layout/DragGhost";
import MapPane from "./components/views/MapPane";
import { NoLibrary, NoMatches } from "./components/views/EmptyStates";
import NewFolderModal from "./components/modals/NewFolderModal";
import ShortcutsModal from "./components/modals/ShortcutsModal";
import ImportModal from "./components/modals/ImportModal";
import HighlightsModal from "./components/modals/HighlightsModal";
import DuplicatesModal from "./components/modals/DuplicatesModal";
import GalleryModal from "./components/modals/GalleryModal";
import RestoreModal from "./components/modals/RestoreModal";
import { scopeTitle } from "./components/layout/PhotoToolbar";
import OnThisDay from "./components/views/OnThisDay";
import SettingsModal, { SettingsSection } from "./components/modals/SettingsModal";
import UpdateBanner from "./components/layout/UpdateBanner";
import { useUpdater } from "./hooks/useUpdater";
import { useThrottled } from "./hooks/useThrottled";
import { useSettings } from "./settings";
import ConfirmDialog from "./components/modals/ConfirmDialog";
import ShareAlbumDialog from "./components/modals/ShareAlbumDialog";
import FollowAlbumDialog, { type FollowTarget } from "./components/modals/FollowAlbumDialog";
import AdminPage from "./components/admin/AdminPage";
import HealthBanner from "./components/admin/HealthBanner";
import { useConfirmRequest } from "./confirm";
import { useAccess } from "./components/auth/ServerGate";
import { plural } from "./utils/plural";

export default function App() {
  const lib = useLibraryState();
  const access = useAccess();
  // Best of focuses on the starred people
  const bestOfFocus = useMemo(
    () => ({ starred: new Set(lib.people.filter((p) => p.starred).map((p) => p.name.toLowerCase())) }),
    [lib.people]
  );
  const welcome = useWelcomeTour();
  const settings = useSettings();
  const updater = useUpdater(settings.checkForUpdates);

  const {
    leftWidth,
    rightWidth,
    isLeftCollapsed,
    setIsLeftCollapsed,
    isRightCollapsed,
    setIsRightCollapsed,
    collapsedSections,
    setCollapsedSections,
    isDraggingPane,
    startPaneDrag,
  } = usePaneLayout(lib);
  const [centerWidth, setCenterWidth] = useState<number>(960);


  const searchInputRef = useRef<HTMLInputElement>(null);
  const gridContainerRef = useRef<HTMLDivElement>(null);
  const centerMainRef = useRef<HTMLElement>(null);

  const client = useClientMode(lib, access);
  const isDraggingOverWindow = useWindowFileDrop(client.onDropPaths);


  // Context Menu State (Photos & Folders)
  const [photoMenuPos, setPhotoMenuPos] = useState<ContextMenuPosition | null>(null);
  const [contextPhoto, setContextPhoto] = useState<PhotoItem | null>(null);
  // Where the right-clicked photo's file is: on this PC (a local library, or All photos showing this PC's copy), or
  // the server it is on
  const contextServer = contextPhoto ? (openLibraryIsAll() ? allPhotosServerOf(contextPhoto.hash) : openLibraryServer()) : null;
  const contextOnPc = !!contextPhoto && inDesktopApp && (platform.localFiles || (openLibraryIsAll() && contextServer === null));
  const [folderMenuPos, setFolderMenuPos] = useState<ContextMenuPosition | null>(null);
  const [contextFolderRel, setContextFolderRel] = useState<string>("");

  // New Subfolder Modal State
  const [isNewFolderModalOpen, setIsNewFolderModalOpen] = useState<boolean>(false);
  const [newFolderInput, setNewFolderInput] = useState<string>("");
  // The library a new folder goes in (its own in All photos)
  const [newFolderRoot, setNewFolderRoot] = useState<string | null>(null);
  // The folder being renamed (its path inside the library), or null when the dialog makes a new folder
  const [renameFolderFrom, setRenameFolderFrom] = useState<string | null>(null);
  // The right-clicked folder as a folder on this PC (null for a server's)
  const contextFolderHere = folderOnThisPc(contextFolderRel);
  // Photos in it and its subfolders: only an empty folder offers "Remove"
  const contextFolderTotal = (() => {
    const find = (nodes: typeof lib.folderTree.nodes): number | null => {
      for (const n of nodes) {
        if (n.fullPath === contextFolderRel) return n.totalCount;
        const inner = find(n.children);
        if (inner !== null) return inner;
      }
      return null;
    };
    return find(lib.folderTree.nodes) ?? 0;
  })();
  const [isPaletteOpen, setIsPaletteOpen] = useState<boolean>(false);
  // The album whose sharing dialog is open (web client)
  const [shareAlbum, setShareAlbum] = useState<{ id: number; name: string; kind?: "album" | "search" } | null>(null);
  const [followAlbum, setFollowAlbum] = useState<FollowTarget | null>(null);
  // The server's admin page: the web client's own server (the account menu), or in the desktop app a server it is
  // signed in to as an admin (Settings → Servers; the event names it)
  const [isAdminOpen, setIsAdminOpen] = useState(false);
  const [adminServer, setAdminServer] = useState<string | null>(null);
  useEffect(() => {
    const open = (e: Event) => {
      setAdminServer((e as CustomEvent<string | undefined>).detail ?? null);
      setIsSettingsOpen(false);
      setIsAdminOpen(true);
    };
    // The tray on the server's computer opens the web client at #admin (after signing in, if need be)
    if (!inDesktopApp && window.location.hash === "#admin") {
      setIsAdminOpen(true);
      history.replaceState(null, "", window.location.pathname + window.location.search);
    }
    window.addEventListener(OPEN_ADMIN_EVENT, open);
    return () => window.removeEventListener(OPEN_ADMIN_EVENT, open);
  }, []);
  // All photos: an edit left photos shared with this user alone (they can look, not change)
  const { setAutoMatchNotice } = lib;
  // An action that failed without anyone catching it says so, instead of seeming to do nothing
  const { setError } = lib;
  useEffect(() => {
    const unhandled = (e: PromiseRejectionEvent) => {
      const message = String(e.reason?.message ?? e.reason ?? "");
      if (!message || /abort|cancel/i.test(message)) return;
      setError(message);
    };
    window.addEventListener("unhandledrejection", unhandled);
    return () => window.removeEventListener("unhandledrejection", unhandled);
  }, [setError]);
  useEffect(() => {
    const note = (e: Event) => {
      const n = (e as CustomEvent<number>).detail;
      setAutoMatchNotice(`${n} photo${n === 1 ? " is" : "s are"} shared with you and can't be changed.`);
    };
    // An album takes the photos that are in its library
    const skipped = (e: Event) => {
      const { count, where } = (e as CustomEvent<{ count: number; where: string }>).detail;
      setAutoMatchNotice(
        `${count} photo${count === 1 ? " isn't" : "s aren't"} on ${where}, so ${count === 1 ? "it wasn't" : "they weren't"} added: back ${count === 1 ? "it" : "them"} up first.`
      );
    };
    // A move stays within a photo's library
    const moveSkipped = (e: Event) => {
      const n = (e as CustomEvent<number>).detail;
      setAutoMatchNotice(`${n} photo${n === 1 ? " is" : "s are"} in another library than that folder, so ${n === 1 ? "it stays" : "they stay"} where ${n === 1 ? "it is" : "they are"}.`);
    };
    window.addEventListener(READ_ONLY_EVENT, note);
    window.addEventListener(ALBUM_SKIPPED_EVENT, skipped);
    window.addEventListener(MOVE_SKIPPED_EVENT, moveSkipped);
    // All photos couldn't list a server or a library: its photos are missing until it is back
    const unreachableNote = (e: Event) => {
      const names = (e as CustomEvent<string[]>).detail;
      if (names.length === 0) setAutoMatchNotice("Every library in All photos is back.");
      else setAutoMatchNotice(`All photos can't reach ${names.join(", ")} right now, so ${names.length === 1 ? "its" : "their"} photos aren't shown. They come back when ${names.length === 1 ? "it is" : "they are"} reachable again.`);
    };
    window.addEventListener(UNREACHABLE_EVENT, unreachableNote);
    // A followed album that is no longer shared with you: the follow ended, the photos stay
    const offEnded = subscribeLocal<{ albums: string[] }>("follows-ended", (e) =>
      setAutoMatchNotice(
        `${e.payload.albums.map((a) => `“${a}”`).join(", ")} ${e.payload.albums.length === 1 ? "is" : "are"} no longer shared with you. The photos you got from ${e.payload.albums.length === 1 ? "it" : "them"} stay in your library.`
      )
    );
    return () => {
      offEnded.then((f) => f());
      window.removeEventListener(READ_ONLY_EVENT, note);
      window.removeEventListener(ALBUM_SKIPPED_EVENT, skipped);
      window.removeEventListener(MOVE_SKIPPED_EVENT, moveSkipped);
      window.removeEventListener(UNREACHABLE_EVENT, unreachableNote);
    };
  }, [setAutoMatchNotice]);
  // Export from All photos or a server's library: into Pictures\Lumina\Export (a local folder exports next to itself)
  const [exportDir, setExportDir] = useState("");
  useEffect(() => {
    if (!platform.exports) return;
    pictureDir()
      .then((pictures) => join(pictures, "Lumina", "Export"))
      .then(setExportDir)
      .catch(() => {});
  }, []);
  const [isSettingsOpen, setIsSettingsOpen] = useState<boolean>(false);
  const [settingsSection, setSettingsSection] = useState<SettingsSection>("general");

  const extraKeysRef = useAppKeys(lib);


  // Block native browser right-click menu everywhere except inside text inputs,
  // while opening custom context menus strictly on Photo cards & Folder tree items!
  const handleRootContextMenu = useCallback((e: React.MouseEvent<HTMLDivElement>) => {
    const target = e.target as HTMLElement;
    const tag = target.tagName.toLowerCase();
    if (tag === "input" || tag === "textarea") {
      return; // allow normal Cut/Copy/Paste inside text fields
    }
    e.preventDefault();
    setPhotoMenuPos(null);
    setFolderMenuPos(null);
  }, []);

  const handlePhotoContextMenu = useCallback(
    (photo: PhotoItem, e: React.MouseEvent) => {
      e.preventDefault();
      e.stopPropagation();
      setFolderMenuPos(null);
      setContextPhoto(photo);
      lib.setActiveHash(photo.hash);
      if (!lib.selectedHashes.has(photo.hash)) {
        lib.setSelectedHashes(new Set([photo.hash]));
      }
      setPhotoMenuPos({ x: e.clientX, y: e.clientY });
    },
    [lib.selectedHashes]
  );

  const handleFolderContextMenu = useCallback(
    (folderRelPath: string, e: React.MouseEvent) => {
      e.preventDefault();
      e.stopPropagation();
      setPhotoMenuPos(null);
      setContextFolderRel(folderRelPath);
      setFolderMenuPos({ x: e.clientX, y: e.clientY });
    },
    []
  );

  // Observe both centerMainRef and gridContainerRef so centerWidth is ALWAYS accurate
  // even when transitioning from 0 photos (onboarding) to a loaded photo library!
  useEffect(() => {
    const mainEl = centerMainRef.current;
    const gridEl = gridContainerRef.current;
    if (!mainEl && !gridEl) return;
    // Collections has no grid: measuring the panel there (no scrollbar) would change the width and lay out
    // every photo again, twice (going in and coming back), for nothing
    if (lib.viewMode === "collections") return;

    // Always the same basis: the grid's inner width (clientWidth excludes the scrollbar) minus its p-4
    // padding. Observing two elements and mixing their widths made the column count flicker.
    const target = gridEl || mainEl!;
    const updateWidth = () => {
      const w = target.clientWidth - 32;
      if (w > 100) setCenterWidth(w);
    };

    updateWidth();
    const ro = new ResizeObserver(updateWidth);
    ro.observe(target);
    return () => ro.disconnect();
  }, [lib.viewMode, lib.photos.length, isLeftCollapsed, isRightCollapsed]);

  // Grid layout: rows (and month headers when sorted by date) computed up front for the virtualizer.
  // Smart search ranks by relevance, so its results get no month headers.
  const isDateSorted =
    (lib.gridSortBy === "DATE_DESC" || lib.gridSortBy === "DATE_ASC") && lib.gridSmartFilter !== "DUPLICATES" && !lib.semanticScores;
  const gridGap = lib.gridStyle === "justified" ? 8 : 14;
  // Laying out every photo again for each frame of a divider drag is what made dragging stutter
  const layoutWidth = useThrottled(centerWidth, isDraggingPane, 120);
  const keptLayout = useRef<{ photos: PhotoItem[]; deps: unknown[]; layout: GridLayout } | null>(null);
  const layout = useMemo(() => {
    const width = Math.max(320, layoutWidth);
    const photos = lib.visiblePhotos;
    // A rating or a tag changes no photo's shape or month: the rows stay as they are
    const deps = [lib.gridStyle, lib.zoomLevel, layoutWidth, isDateSorted, gridGap];
    const kept = keptLayout.current;
    if (kept && sameDeps(kept.deps, deps) && sameLayoutPhotos(kept.photos, photos)) {
      keptLayout.current = { ...kept, photos };
      return kept.layout;
    }
    const made = (layout: GridLayout) => {
      keptLayout.current = { photos, deps, layout };
      return layout;
    };
    // Each photo's month worked out once (the layout asks for it more than once per photo)
    const months = isDateSorted ? photos.map((p) => monthKeyOf(p.captured_at)) : [];
    const grouping = isDateSorted ? { groupKey: (i: number) => months[i], groupLabel: monthLabel } : {};
    if (lib.gridStyle === "justified") {
      return made(
        buildJustifiedLayout(photos, {
          width,
          gap: gridGap,
          headerHeight: 44,
          targetRowHeight: Math.round(110 + lib.zoomLevel * 300),
          ...grouping,
        })
      );
    }
    const targetCardW = 115 + lib.zoomLevel * 325;
    const columns = Math.max(1, Math.min(12, Math.floor(width / targetCardW)));
    const cardW = Math.floor((width - (columns - 1) * gridGap) / columns);
    const thumbH = Math.max(90, Math.min(380, Math.round(cardW * 0.74)));
    return made(
      buildSquareLayout(photos.length, {
        width,
        gap: gridGap,
        headerHeight: 44,
        columns,
        cardHeight: thumbH + SQUARE_FOOTER_HEIGHT,
        ...grouping,
      })
    );
  }, [lib.visiblePhotos, lib.gridStyle, lib.zoomLevel, layoutWidth, isDateSorted, gridGap]);

  const rowVirtualizer = useVirtualizer({
    count: layout.rows.length,
    getScrollElement: () => gridContainerRef.current,
    estimateSize: (i) => {
      const row = layout.rows[i];
      if (!row) return 0;
      return row.kind === "photos" ? row.height + gridGap : row.height;
    },
    overscan: 3,
  });

  useEffect(() => {
    rowVirtualizer.measure();
  }, [layout, rowVirtualizer]);

  // A new order starts at the top: otherwise the grid stays where it was scrolled and the change is easy to miss
  const firstSortRef = useRef(true);
  useEffect(() => {
    if (firstSortRef.current) {
      firstSortRef.current = false;
      return;
    }
    rowVirtualizer.scrollToOffset(0);
  }, [lib.gridSortBy]);

  // When a library opens, the photo shown on the right is scrolled into view, once its rows are laid out
  const revealedFolderRef = useRef<string | null>(null);
  useEffect(() => {
    if (!lib.folder || revealedFolderRef.current === lib.folder || layout.rows.length === 0) return;
    revealedFolderRef.current = lib.folder;
    const idx = lib.activeHash ? lib.visiblePhotos.findIndex((p) => p.hash === lib.activeHash) : -1;
    if (idx > 0) rowVirtualizer.scrollToIndex(layout.rowOfPhoto[idx] ?? 0, { align: "center" });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [lib.folder, layout]);

  const navigateToIndex = useCallback(
    (nextIdx: number, extendSelection: boolean) => {
      const targetPhoto = lib.visiblePhotos[nextIdx];
      if (!targetPhoto) return;

      lib.setActiveHash(targetPhoto.hash);
      const anchorHash = lib.selectionAnchorHashRef.current;
      const anchorIdx = anchorHash
        ? lib.visiblePhotos.findIndex((p) => p.hash === anchorHash)
        : -1;
      if (extendSelection && anchorIdx !== -1) {
        const start = Math.min(anchorIdx, nextIdx);
        const end = Math.max(anchorIdx, nextIdx);
        const nextSet = new Set(lib.selectedHashes);
        for (let i = start; i <= end; i++) nextSet.add(lib.visiblePhotos[i].hash);
        lib.setSelectedHashes(nextSet);
      } else {
        lib.setSelectedHashes(new Set([targetPhoto.hash]));
        lib.selectionAnchorHashRef.current = targetPhoto.hash;
      }

      rowVirtualizer.scrollToIndex(layout.rowOfPhoto[nextIdx] ?? 0, { align: "auto" });
    },
    [lib.visiblePhotos, layout, lib.selectedHashes, rowVirtualizer]
  );

  const activeIndex = () =>
    lib.activeHash ? lib.visiblePhotos.findIndex((p) => p.hash === lib.activeHash) : -1;

  // Left/right (and the Loupe): previous/next photo in the list
  const navigateByOffset = (offset: number, extendSelection: boolean) => {
    if (reviewPhoto) return;
    if (lib.visiblePhotos.length === 0) return;
    const cur = activeIndex();
    const next = cur === -1 ? 0 : Math.max(0, Math.min(lib.visiblePhotos.length - 1, cur + offset));
    navigateToIndex(next, extendSelection);
  };

  // Up/down: the photo in the row above/below that is visually closest (rows differ in length)
  const navigateVertical = (direction: 1 | -1, extendSelection: boolean) => {
    if (lib.visiblePhotos.length === 0) return;
    const cur = activeIndex();
    navigateToIndex(cur === -1 ? 0 : verticalNeighbor(layout, cur, direction), extendSelection);
  };

  // Explorer-style: right-clicking a photo inside the selection acts on the whole selection,
  // right-clicking any other photo acts on that photo only (and selects it)
  function contextMenuTargets(hash: string): string[] {
    if (lib.selectedHashes.has(hash)) return Array.from(lib.selectedHashes);
    lib.setSelectedHashes(new Set([hash]));
    return [hash];
  }

  // People tab: the person whose profile picture is being chosen
  const [coverPickerPerson, setCoverPickerPerson] = useState<string | null>(null);
  // A photo opened from the face review: the Loupe shows it alone, on top of the review, and Esc goes back to it
  const [reviewPhoto, setReviewPhoto] = useState<string | null>(null);
  useEffect(() => {
    if (!lib.isLoupeOpen) setReviewPhoto(null);
  }, [lib.isLoupeOpen]);

  // Dialogs that sit on top of the grid: while one is open, grid shortcuts must not touch photos behind it.
  // (The Loupe is deliberately not here: triaging inside the Loupe is the point of it.)
  const confirmRequest = useConfirmRequest();
  const isDialogOpen =
    confirmRequest !== null ||
    isPaletteOpen ||
    isSettingsOpen ||
    lib.importSource !== null ||
    lib.highlights !== null ||
    lib.duplicates !== null ||
    lib.galleryTarget !== null ||
    lib.restoreTarget !== null ||
    welcome.isOpen ||
    lib.exportTargets !== null ||
    lib.isCommitModalOpen ||
    lib.isHealthModalOpen ||
    lib.isSessionLogModalOpen ||
    lib.isShortcutsModalOpen ||
    Boolean(lib.aiBatchReport) ||
    isNewFolderModalOpen ||
    (Boolean(lib.faceReviewPerson) && !lib.isLoupeOpen) ||
    coverPickerPerson !== null ||
    Boolean(lib.isScanningFolder || lib.scanProgress || lib.ollamaPullProgress);
  // Collections shows no photo grid: grid shortcuts (P, X, 1-5 ...) must not act on a hidden selection
  const anyFilterActive =
    lib.smartFilter !== "ALL" ||
    lib.mediaFilter !== "ALL" ||
    lib.searchQuery.trim() !== "" ||
    lib.activeSubfolder !== "ALL" ||
    lib.activeEvent !== "ALL" ||
    lib.activeTag !== "ALL" ||
    lib.activeAlbumId !== null ||
    lib.peopleFilter !== null ||
    lib.hashFilter !== null ||
    lib.selectedPeriodRange !== null;
  const isPhotoTab = lib.viewMode !== "collections";
  const isBlockingModalOpen = isDialogOpen || !isPhotoTab;

  const closeBlockingModals = () => {
    setIsPaletteOpen(false);
    setIsSettingsOpen(false);
    lib.setImportSource(null);
    lib.setHighlights(null);
    lib.setDuplicates(null);
    lib.setGalleryTarget(null);
    lib.setRestoreTarget(null);
    lib.setExportTargets(null);
    lib.setIsCommitModalOpen(false);
    lib.setIsHealthModalOpen(false);
    lib.setIsSessionLogModalOpen(false);
    lib.setIsShortcutsModalOpen(false);
    lib.setAiBatchReport(null);
    setIsNewFolderModalOpen(false);
    // Face Review handles Escape itself (it may first close its own spotlight view)
  };

  // Collections and People open the Photos tab filtered to one album, smart album, trip or person
  const openInPhotos = (apply: () => void) => {
    lib.clearAllFilters();
    apply();
    lib.setViewMode("grid");
  };

  const openFaceReview = () =>
    lib.setFaceReviewPerson(
      lib.people.find((p) => (lib.pendingFaceCounts[p.name] || 0) > 0)?.name || UNKNOWN_FACES
    );


  // The palette opens over the app, but not on top of another dialog
  const togglePalette = () => {
    if (isPaletteOpen) setIsPaletteOpen(false);
    else if (!isDialogOpen) setIsPaletteOpen(true);
  };
  const openSettings = (section: SettingsSection = "general") => {
    setSettingsSection(section);
    setIsSettingsOpen(true);
  };
  extraKeysRef.current = { lib, isBlockingModalOpen, isDialogOpen, canEdit: access.edit, togglePalette, openSettings };

  // ---------- Drag photos onto folders, people and quick filters ----------
  const hashesForDrag = (hash: string): string[] => {
    if (lib.selectedHashes.has(hash)) return Array.from(lib.selectedHashes);
    lib.setSelectedHashes(new Set([hash]));
    lib.setActiveHash(hash);
    lib.selectionAnchorHashRef.current = hash;
    return [hash];
  };
  // The notice waits for the result: it names the photos that changed, and none when the change failed
  // (the error says why) or a library couldn't take it (its own notice says so)
  const handleDropPhotos = async (hashes: string[], target: DropTarget) => {
    const all = (ok: boolean) => (ok ? hashes.length : 0);
    let changed: number;
    switch (target.kind) {
      case "folder":
        changed = await lib.handleBatchStageMove(target.value, hashes);
        break;
      case "person":
        changed = all(await lib.handleBatchAssignPerson(target.value, hashes));
        break;
      case "trash":
        changed = await lib.handleRejectToTrash(hashes);
        break;
      case "pick":
        changed = all(await lib.handleSetFlag("pick", hashes));
        break;
      case "basket":
        changed = all(await lib.handleToggleBasketSelection(hashes, true));
        break;
      default:
        return;
    }
    if (changed > 0) lib.setAutoMatchNotice(`${target.label}: ${plural(changed, "photo")}. Ctrl+Z undoes it.`);
  };
  const { drag, onCardPointerDown: startPhotoDrag } = usePhotoDrag(hashesForDrag, handleDropPhotos);
  // Dropping photos on a folder, person or filter changes them: not for users who may only look
  const onCardPointerDown: typeof startPhotoDrag = access.edit ? startPhotoDrag : () => {};
  const dragPhoto = drag ? lib.visiblePhotos.find((p) => p.hash === drag.thumbHash) : undefined;

  const jobs = [...backgroundJobsOf(lib), ...client.jobs];
  useCloseBehaviour(jobs, lib.setError);

  const getSearchSuggestions = useSearchSuggestions(lib);


  // Save the current search as a smart album (input in the filter bar)
  const [saveSearchName, setSaveSearchName] = useState<string | null>(null);

  const paletteActions = buildPaletteActions({
    access,
    lib,
    searchInputRef,
    setSaveSearchName,
    openFaceReview,
    openWelcomeTour: welcome.open,
    openSettings,
    checkForUpdates: updater.checkNow,
    isLeftCollapsed,
    setIsLeftCollapsed,
    isRightCollapsed,
    setIsRightCollapsed,
  });


  // In the Loupe, buttons and keys change the photo shown, not every photo selected in the grid behind it
  const shownOnly = lib.isLoupeOpen && lib.activeHash ? [lib.activeHash] : undefined;
  const onShown = {
    setFlag: (flag: "pick" | "reject" | null) => lib.handleSetFlag(flag, shownOnly),
    // Whether every photo the P key would change is a pick already (P then takes the pick off)
    allPicked: () => {
      const hashes = shownOnly ?? [...lib.selectedHashes];
      return hashes.length > 0 && hashes.every((h) => lib.photoByHash.get(h)?.flag === "pick");
    },
    stageMove: (target: string | null) => lib.handleBatchStageMove(target, shownOnly),
    reject: () => lib.handleRejectToTrash(shownOnly),
    rate: (rating: number) => lib.handleBatchRate(rating, shownOnly),
    colorLabel: (color: "red" | "yellow" | "green" | "blue" | null) => lib.handleSetColorLabel(color, shownOnly),
    pin: () => lib.handleToggleBasketSelection(shownOnly),
    rotate: (delta: number) => lib.handleRotateSelection(delta, shownOnly),
  };

  useKeyboardShortcuts({
    activeHash: lib.activeHash,
    activePhoto: lib.activePhoto,
    selectedHashes: lib.selectedHashes,
    isLoupeOpen: lib.isLoupeOpen,
    setIsLoupeOpen: lib.setIsLoupeOpen,
    setIsDrawingFace: lib.setIsDrawingFace,
    setDrawnBox: lib.setDrawnBox,
    setActiveBulkPopover: lib.setActiveBulkPopover,
    isBlockingModalOpen: isDialogOpen,
    closeBlockingModals,
    isPhotoTab,
    hasPopoverOrDrawing: lib.activeBulkPopover !== null || lib.isDrawingFace || lib.drawnBox !== null,
    clearSelection: () => lib.setSelectedHashes(new Set()),
    navigateByOffset,
    navigateVertical,
    autoAdvance: lib.autoAdvance,
    searchInputRef,
    handleSetFlag: onShown.setFlag,
    allPicked: onShown.allPicked,
    handleRejectToTrash: onShown.reject,
    handleBatchRate: onShown.rate,
    handleSetColorLabel: onShown.colorLabel,
    handleRotateSelection: onShown.rotate,
    handleAiAnalyzeSingle: lib.handleAiAnalyzeSingle,
    setViewMode: lib.setViewMode,
    setCompareZoom: lib.setCompareZoom,
    setComparePan: lib.setComparePan,
    handleToggleBasketSelection: onShown.pin,
    canEdit: access.edit,
  });

  return (
    <div
      onContextMenu={handleRootContextMenu}
      className="flex flex-col h-screen bg-surface text-zinc-100 select-none overflow-hidden relative"
    >
      {/* Startup splash is the native splash window (closed by close_splashscreen once React runs) */}
      {/* Full-Window Drag-and-Drop Overlay */}
      {isDraggingOverWindow && (
        <div className="fixed inset-0 z-[99990] bg-zinc-950/85 backdrop-blur-sm border-2 border-dashed border-emerald-500/60 flex flex-col items-center justify-center gap-3 pointer-events-none animate-in fade-in">
          <FolderOpen className="w-12 h-12 text-emerald-400" />
          <h2 className="text-xl font-semibold text-white">{client.dropHint}</h2>
        </div>
      )}

      <TopHeaderBar
        onError={lib.setError}
        folder={lib.folder}
        photos={lib.photos}
        visiblePhotos={lib.visiblePhotos}
        stagedPhotosCount={lib.stagedPhotos.length}
        gpsPhotosCount={lib.gpsPhotosCount}
        isLeftCollapsed={isLeftCollapsed}
        setIsLeftCollapsed={setIsLeftCollapsed}
        isRightCollapsed={isRightCollapsed}
        setIsRightCollapsed={setIsRightCollapsed}
        isScanningFolder={lib.isScanningFolder}
        viewMode={lib.viewMode}
        setViewMode={lib.setViewMode}
        searchQuery={lib.searchQuery}
        setSearchQuery={lib.setSearchQuery}
        searchInputRef={searchInputRef}
        ollamaStatus={lib.ollamaStatus}
        setOllamaStatus={lib.setOllamaStatus}
        aiModel={lib.aiModel}
        setAiModel={lib.setAiModel}
        isLoadingVram={lib.isLoadingVram}
        setIsLoadingVram={lib.setIsLoadingVram}
        faceScanProgress={lib.faceScanProgress}
        faceModelDownload={lib.faceModelDownload}
        aiBatchProgress={lib.aiBatchProgress}
        handleStopAiBatch={lib.handleStopAiBatch}
        handleOpenFolder={lib.handleOpenFolder}
        onOpenImport={platform.localFiles ? () => lib.openImport() : undefined}
        onOpenServerLibrary={inDesktopApp ? (root, server) => lib.handleLoadFolderPath(root, server) : undefined}
        recentFolders={lib.recentFolders}
        updateRecentFolders={lib.updateRecentFolders}
        onOpenAllPhotos={() => lib.handleLoadFolderPath(ALL_PHOTOS)}
        onOpenRecentFolder={platform.fullApp ? (path) => lib.handleLoadFolderPath(path) : undefined}
        onUpload={client.pickAndUpload}
        serverLabel={client.server ? client.serverLabel : undefined}
        handleRescanFolder={lib.handleRescanFolder}
        setIsCommitModalOpen={lib.setIsCommitModalOpen}
        handleDismissAllStaged={lib.handleDismissAllStaged}
        handleBatchScanFacesOnnx={lib.handleBatchScanFacesOnnx}
        handleCancelFaceScan={lib.handleCancelFaceScan}
        runBatchAiOnList={lib.runBatchAiOnList}
        simpleMode={lib.simpleMode}
        toggleSimpleMode={lib.toggleSimpleMode}
        smartSearch={lib.smartSearch}
        onToggleSmartSearch={lib.toggleSmartSearch}
        getSearchSuggestions={getSearchSuggestions}
        canUndo={lib.canUndo}
        canRedo={lib.canRedo}
        handleUndo={lib.handleUndo}
        handleRedo={lib.handleRedo}
        setIsShortcutsModalOpen={lib.setIsShortcutsModalOpen}
        onOpenWelcomeTour={welcome.open}
        onOpenSettings={() => openSettings()}
        setIsSessionLogModalOpen={lib.setIsSessionLogModalOpen}
        sessionLogsCount={lib.sessionLogs.length}
        handlePullDefaultAiModel={lib.handlePullDefaultAiModel}
        totalPendingFaceMatches={Object.values(lib.pendingFaceCounts).reduce((a, b) => a + b, 0)}
        onOpenFaceReviewStudio={openFaceReview}
      />

      {/* Main Resizable 3-Pane Workspace */}
      <div className="flex flex-1 overflow-hidden relative">
        {!isLeftCollapsed && isPhotoTab && (
          <>
            {lib.viewMode === "people" ? (
              <PeopleSidebar
                width={leftWidth}
                people={lib.people}
                pendingCounts={lib.pendingFaceCounts}
                totalPhotos={lib.photos.length}
                filter={lib.peopleFilter}
                onChange={lib.setPeopleFilter}
                onReview={(name) => lib.setFaceReviewPerson(name)}
                onWhoIsThis={() => lib.setFaceReviewPerson(UNKNOWN_FACES)}
                onChooseCover={setCoverPickerPerson}
                onRename={lib.handleRenamePerson}
                onSetHidden={lib.handleSetPersonHidden}
                onSetStarred={lib.handleSetPersonStarred}
                onNamesChanged={() => {
                  // The photos first: People counts from the names they show
                  void lib.silentRescan().then(() => lib.refreshPeople());
                }}
                collapsedSections={collapsedSections}
                onToggleSection={(id) =>
                  setCollapsedSections((prev) => (prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id]))
                }
              />
            ) : (
            <LeftSidebar
              leftWidth={leftWidth}
              photos={lib.photos}
              simpleMode={lib.simpleMode}
              smartFilter={lib.smartFilter}
              setSmartFilter={lib.setSmartFilter}
              hasPeopleFilter={lib.peopleFilter !== null}
              clearPeopleFilter={() => lib.setPeopleFilter(null)}
              activeSubfolder={lib.activeSubfolder}
              setActiveSubfolder={lib.setActiveSubfolder}
              activeEvent={lib.activeEvent}
              setActiveEvent={lib.setActiveEvent}
              setActiveTag={lib.setActiveTag}
              picksCount={lib.picksCount}
              basketCount={lib.basketCount}
              rejectsCount={lib.rejectsCount}
              screenshotPhotosCount={lib.screenshotPhotosCount}
              whatsappPhotosCount={lib.whatsappPhotosCount}
              totalBurstGroups={lib.totalBurstGroups}
              duplicatePhotosCount={lib.duplicatePhotosCount}
              gpsPhotosCount={lib.gpsPhotosCount}
              stagedPhotosCount={lib.stagedPhotos.length}
              eyesClosedCount={lib.eyesClosedCount}
              softFocusCount={lib.softFocusCount}
              videosCount={lib.videosCount}
              mediaFilter={lib.mediaFilter}
              setMediaFilter={lib.setMediaFilter}
              stillsCount={lib.stillsCount}
              shownCount={lib.shownCount}
              folderTree={lib.folderTree}
              expandedFolders={lib.expandedFolders}
              setExpandedFolders={lib.setExpandedFolders}
              handleEmptyTrashToRecycleBin={access.admin || (openLibraryIsAll() && allPhotosTrashLibraries().length > 0) ? lib.handleEmptyTrashToRecycleBin : undefined}
              onFolderContextMenu={handleFolderContextMenu}
              collapsedSections={collapsedSections}
              onToggleSection={(id) =>
                setCollapsedSections((prev) => (prev.includes(id) ? prev.filter((x) => x !== id) : [...prev, id]))
              }
            />
            )}

            <div
              onMouseDown={() => startPaneDrag("left")}
              className="w-1 bg-zinc-800/50 hover:bg-emerald-500 active:bg-emerald-400 cursor-col-resize transition-colors shrink-0 z-10"
              title="Drag to resize left pane"
            />
          </>
        )}

        {/* CENTER VIRTUALIZED CANVAS */}
        <main
          ref={centerMainRef}
          className="flex-1 bg-surface flex flex-col overflow-hidden relative min-w-[260px]"
        >
          {lib.viewMode === "collections" ? (
            <CollectionsView
              albums={lib.albums}
              albumCounts={lib.albumCounts}
              savedSearches={lib.savedSearches}
              trips={lib.trips}
              tripEntries={lib.autoEvents}
              photoByHash={lib.photoByHash}
              onOpenAlbum={(id) => openInPhotos(() => lib.setActiveAlbumId(id))}
              onOpenSavedSearch={(saved) => openInPhotos(() => lib.runSavedSearch(saved))}
              onOpenTrip={(id) => openInPhotos(() => lib.setActiveEvent(id))}
              onCreateAlbum={(name) => lib.handleCreateAlbum(name)}
              onRenameAlbum={lib.handleRenameAlbum}
              onDeleteAlbum={lib.handleDeleteAlbum}
              onDeleteSavedSearch={lib.handleDeleteSavedSearch}
              onRenameTrip={lib.handleRenameTrip}
              tripPhotos={lib.tripPhotos}
              // Albums are shared with the accounts of the server the library is on (the web client's, or one
              // the desktop app opened a library of)
              onShareAlbum={!openLibraryIsLocal() && access.edit ? setShareAlbum : undefined}
              onFollowAlbum={inDesktopApp ? setFollowAlbum : undefined}
              pickHighlights={lib.pickHighlights}
              bestOfFocus={bestOfFocus}
              onShareGallery={platform.exports ? (title, hashes) => lib.openGallery(title, hashes) : undefined}
              onHighlights={(title, hashes, count, focus) =>
                lib.openHighlights(
                  title,
                  hashes.map((h) => lib.photoByHash.get(h)).filter((p): p is PhotoItem => Boolean(p)),
                  count,
                  focus
                )
              }
            />
          ) : (
          <>
          {lib.isTimelineOpen && (
            <TimelineDrawer
              timelineBuckets={lib.timelineBuckets}
              selectedPeriodRange={lib.selectedPeriodRange}
              setSelectedPeriodRange={lib.setSelectedPeriodRange}
              dragAnchorDay={lib.dragAnchorDay}
              setDragAnchorDay={lib.setDragAnchorDay}
              setIsTimelineOpen={lib.setIsTimelineOpen}
            />
          )}

          {lib.photos.length > 0 && <PhotoToolbar lib={lib} />}

          <FilterBar lib={lib} saveSearchName={saveSearchName} setSaveSearchName={setSaveSearchName} />

          <ResultBanners lib={lib} />
          {lib.isGridUpdating && (
            <div className="absolute top-28 left-1/2 -translate-x-1/2 z-30 flex items-center gap-2 px-3 py-1.5 rounded-full bg-zinc-900/95 border border-zinc-700 text-xs text-zinc-200 shadow-xl pointer-events-none">
              <Loader2 className="w-3.5 h-3.5 animate-spin text-emerald-400" />
              {lib.gridSortBy !== lib.sortBy ? "Sorting…" : "Filtering…"}
            </div>
          )}
          {settings.onThisDay && lib.viewMode === "grid" && !anyFilterActive && (
            <OnThisDay
              photos={lib.photos}
              culling={lib.culling}
              onOpenDay={(date, hashes) => {
                lib.setHashFilter({
                  label: `On this day · ${new Date(`${date}T12:00:00`).toLocaleDateString(undefined, { day: "numeric", month: "short", year: "numeric" })}`,
                  hashes: new Set(hashes),
                });
              }}
            />
          )}

          {lib.viewMode === "map" ? (
            <MapPane lib={lib} />
          ) : lib.viewMode === "compare" ? (
            <CompareView
              comparePhotos={lib.comparePhotos}
              activeHash={lib.activeHash}
              setActiveHash={lib.setActiveHash}
              compareZoom={lib.compareZoom}
              setCompareZoom={lib.setCompareZoom}
              comparePan={lib.comparePan}
              setComparePan={lib.setComparePan}
              setViewMode={lib.setViewMode}
              photos={lib.photos}
              setSelectedHashes={lib.setSelectedHashes}
              setAutoMatchNotice={lib.setAutoMatchNotice}
              onKeepAndTrashRest={lib.handleKeepAndTrashRest}
              compareCandidateCount={lib.compareCandidateCount}
              culling={lib.culling}
            />
          ) : lib.photos.length === 0 ? (
            <NoLibrary lib={lib} gridContainerRef={gridContainerRef} />
          ) : lib.visiblePhotos.length === 0 ? (
            <NoMatches lib={lib} gridContainerRef={gridContainerRef} />
          ) : (
            <VirtualPhotoGrid
              gridContainerRef={gridContainerRef}
              rowVirtualizer={rowVirtualizer}
              layout={layout}
              gridStyle={lib.gridStyle}
              cardDetails={lib.cardDetails}
              visiblePhotos={lib.visiblePhotos}
              selectedHashes={lib.selectedHashes}
              activeHash={lib.activeHash}
              analyzingHashes={lib.analyzingHashes}
              burstGroupCounts={lib.burstGroupCounts}
              sharpestInGroup={lib.sharpestInGroup}
              culling={lib.culling}
              showAllBurstVersions={lib.showAllBurstVersions}
              expandedBurstGroups={lib.expandedBurstGroups}
              simpleMode={lib.simpleMode}
              handlePhotoClick={lib.handlePhotoClick}
              onPhotoContextMenu={handlePhotoContextMenu}
              onCardPointerDown={onCardPointerDown}
              setActiveHash={lib.setActiveHash}
              setIsLoupeOpen={lib.setIsLoupeOpen}
              toggleBurstGroupExpand={lib.toggleBurstGroupExpand}
            />
          )}

          <BulkActionDock
            selectedHashes={lib.selectedHashes}
            setSelectedHashes={lib.setSelectedHashes}
            visiblePhotos={lib.visiblePhotos}
            activeBulkPopover={lib.activeBulkPopover}
            setActiveBulkPopover={lib.setActiveBulkPopover}
            bulkInput={lib.bulkInput}
            cityQuery={lib.cityQuery}
            setBulkInput={lib.setBulkInput}
            citySearchResults={lib.citySearchResults}
            shiftHoursInput={lib.shiftHoursInput}
            setShiftHoursInput={lib.setShiftHoursInput}
            shiftMinutesInput={lib.shiftMinutesInput}
            setShiftMinutesInput={lib.setShiftMinutesInput}
            setIsPickingMapLocation={lib.setIsPickingMapLocation}
            setViewMode={lib.setViewMode}
            setCompareZoom={lib.setCompareZoom}
            setComparePan={lib.setComparePan}
            handleSetFlag={lib.handleSetFlag}
        handleRejectToTrash={() => lib.handleRejectToTrash()}
            handleBatchRate={lib.handleBatchRate}
            handleSetColorLabel={lib.handleSetColorLabel}
            handleRotateSelection={lib.handleRotateSelection}
            handleBatchAddTag={lib.handleBatchAddTag}
            handleBatchStageMove={lib.handleBatchStageMove}
            handleSearchCities={lib.handleSearchCities}
            handleAssignCity={lib.handleAssignCity}
            handleShiftTimestamps={lib.handleShiftTimestamps}
            handleToggleBasketSelection={lib.handleToggleBasketSelection}
            handleForceRescanExifSelected={lib.handleForceRescanExifSelected}
            runBatchAiOnList={lib.runBatchAiOnList}
            handleBatchAssignPerson={lib.handleBatchAssignPerson}
            albums={lib.albums}
            handleAddToAlbum={lib.handleAddToAlbum}
            handleCreateAlbum={lib.handleCreateAlbum}
            onExport={platform.exports || platform.browserDownloads ? () => lib.openExport() : undefined}
            // In a browser: one original as itself, several as a zip the server makes
            onDownload={platform.browserDownloads ? () => void lib.downloadInBrowser([...lib.selectedHashes]) : client.downloadSelection}
            onRemoveLocal={client.removeLocalSelection}
          />
          </>
          )}
        </main>

        {/* RIGHT INSPECTOR PANE */}
        {!isRightCollapsed && isPhotoTab && lib.activePhoto && (
          <>
            <div
              onMouseDown={() => startPaneDrag("right")}
              className="w-1 bg-zinc-800/50 hover:bg-emerald-500 active:bg-emerald-400 cursor-col-resize transition-colors shrink-0 z-10"
              title="Drag to resize right inspector freely"
            />

            <RightInspector
              rightWidth={rightWidth}
              simpleMode={lib.simpleMode}
              activePhoto={lib.activePhoto}
              selectedCount={lib.selectedHashes.size}
              setPhotos={lib.setPhotos}
              selectedFaceId={lib.selectedFaceId}
              setSelectedFaceId={lib.setSelectedFaceId}
              isDrawingFace={lib.isDrawingFace}
              setIsDrawingFace={lib.setIsDrawingFace}
              drawStart={lib.drawStart}
              setDrawStart={lib.setDrawStart}
              drawnBox={lib.drawnBox}
              setDrawnBox={lib.setDrawnBox}
              faceNameInput={lib.faceNameInput}
              setFaceNameInput={lib.setFaceNameInput}
              isDetectingSingleFace={lib.isDetectingSingleFace}
              analyzingHashes={lib.analyzingHashes}
              isEditingInspectorLocation={lib.isEditingInspectorLocation}
              setIsEditingInspectorLocation={lib.setIsEditingInspectorLocation}
              inspectorLocationQuery={lib.inspectorLocationQuery}
              setInspectorLocationQuery={lib.setInspectorLocationQuery}
              citySearchResults={lib.citySearchResults}
              setCitySearchResults={lib.setCitySearchResults}
              tagInput={lib.tagInput}
              setTagInput={lib.setTagInput}
              setIsLoupeOpen={lib.setIsLoupeOpen}
              setViewMode={lib.setViewMode}
              setSelectedHashes={lib.setSelectedHashes}
              setIsPickingMapLocation={lib.setIsPickingMapLocation}
              handleDetectFacesSingleOnnx={lib.handleDetectFacesSingleOnnx}
              handleSaveFaceAndAutomatch={lib.handleSaveFaceAndAutomatch}
              handleClearFace={lib.handleClearFace}
              handleSetFlag={lib.handleSetFlag}
        handleRejectToTrash={() => lib.handleRejectToTrash()}
              handleBatchRate={lib.handleBatchRate}
              handleRotateSelection={lib.handleRotateSelection}
              handleSetColorLabel={lib.handleSetColorLabel}
              handleAiAnalyzeSingle={lib.handleAiAnalyzeSingle}
              handleForceRescanExifSelected={lib.handleForceRescanExifSelected}
              handleSearchCities={lib.handleSearchCities}
              handleAssignCity={lib.handleAssignCity}
              handleAssignCustomLocationText={lib.handleAssignCustomLocationText}
              handleBatchAddTag={lib.handleBatchAddTag}
              refreshPeople={lib.refreshPeople}
              onOpenFaceReviewModal={(personName) => lib.setFaceReviewPerson(personName)}
            />
          </>
        )}

        <ToastStack
          toasts={lib.toasts}
          onDismiss={lib.dismissToast}
          onOpenSessionLog={() => lib.setIsSessionLogModalOpen(true)}
        />
      </div>

      {/* Permanent Studio Status Bar */}
      <BottomStatusBar
        totalPhotos={lib.photos.length}
        visibleCount={lib.visiblePhotos.length}
        selectedCount={lib.selectedHashes.size}
        viewMode={lib.viewMode}
        zoomLevel={lib.zoomLevel}
        setZoomLevel={lib.setZoomLevel}
        jobs={jobs}
        sessionLogsCount={lib.sessionLogs.length}
        onOpenSessionLog={() => lib.setIsSessionLogModalOpen(true)}
      />

      <CommandPalette isOpen={isPaletteOpen} onClose={() => setIsPaletteOpen(false)} actions={paletteActions} />

      <DragGhost drag={drag} dragPhoto={dragPhoto} />


      {/* Right-Click Photo Context Menu */}
      <PhotoContextMenu
        position={photoMenuPos}
        onClose={() => setPhotoMenuPos(null)}
        onOpenDefault={contextOnPc ? () => {
          if (contextPhoto) {
            lib.handleOpenInDefaultViewer(
              diskPathOf(contextPhoto)
            );
          }
        } : contextServer && platform.exports ? () => {
          // A server's photo: its original is downloaded first, then opened
          if (!contextPhoto) return;
          lib.setAutoMatchNotice(`Downloading ${contextPhoto.name} to open it…`);
          callLocal<{ hash: string; path: string }[]>("fetch_originals", { photos: [{ server: contextServer, hash: contextPhoto.hash }], folder: "open" })
            .then((got) => {
              if (got[0]) lib.handleOpenInDefaultViewer(got[0].path);
              else lib.setError(`Couldn't download ${contextPhoto.name}.`);
            })
            .catch((err) => lib.setError(`Couldn't download ${contextPhoto.name}: ${err}`));
        } : undefined}
        onRevealInFolder={!contextOnPc ? undefined : () => {
          if (contextPhoto) {
            lib.handleRevealInFileManager(
              diskPathOf(contextPhoto)
            );
          }
        }}
        onCopyFullImage={!contextOnPc ? undefined : async () => {
          if (!contextPhoto) return;
          try {
            await call("copy_image_to_clipboard", { path: contextPhoto.path });
            lib.addLog(
              "LIBRARY",
              `Copied full-res image to clipboard: ${contextPhoto.name}`
            );
            lib.setAutoMatchNotice(
              `Copied "${contextPhoto.name}" (full resolution) to clipboard!`
            );
          } catch (err) {
            lib.setError(String(err));
          }
        }}
        onCopyPath={!contextOnPc ? undefined : () => {
          if (!contextPhoto) return;
          const diskPath = diskPathOf(contextPhoto);
          navigator.clipboard?.writeText(diskPath).catch(() => {});
          lib.setAutoMatchNotice(`Copied file path: ${diskPath}`);
        }}
        onPickPhoto={!access.edit ? undefined : () => {
          if (contextPhoto) lib.handleSetFlag("pick", contextMenuTargets(contextPhoto.hash));
        }}
        onStageTrash={!access.edit ? undefined : () => {
          if (contextPhoto) lib.handleRejectToTrash(contextMenuTargets(contextPhoto.hash));
        }}
        onFindSimilar={() => {
          if (contextPhoto) lib.handleFindSimilar(contextPhoto);
        }}
        onRate={!access.edit ? undefined : (stars) => {
          if (contextPhoto) lib.handleBatchRate(stars, contextMenuTargets(contextPhoto.hash));
        }}
        onColorLabel={!access.edit ? undefined : (color) => {
          if (contextPhoto) lib.handleSetColorLabel(color, contextMenuTargets(contextPhoto.hash));
        }}
        onRotate={!access.edit ? undefined : (degrees) => {
          if (contextPhoto) lib.handleRotateSelection(degrees, contextMenuTargets(contextPhoto.hash));
        }}
        onExport={!platform.exports && !platform.browserDownloads ? undefined : () => {
          if (contextPhoto) lib.openExport(contextMenuTargets(contextPhoto.hash));
        }}
        onShareGallery={!platform.exports ? undefined : () => {
          if (contextPhoto) lib.openGallery(scopeTitle(lib), contextMenuTargets(contextPhoto.hash));
        }}
        albums={lib.albums}
        onAddToAlbum={!access.edit ? undefined : (albumId) => {
          if (contextPhoto) lib.handleAddToAlbum(albumId, contextMenuTargets(contextPhoto.hash));
        }}
        onCreateAlbum={!access.edit ? undefined : (name) => {
          if (contextPhoto) lib.handleCreateAlbum(name, contextMenuTargets(contextPhoto.hash));
        }}
        onRemoveFromAlbum={
          lib.activeAlbumId !== null && access.edit
            ? () => {
                if (contextPhoto && lib.activeAlbumId !== null) {
                  lib.handleRemoveFromAlbum(lib.activeAlbumId, contextMenuTargets(contextPhoto.hash));
                }
              }
            : undefined
        }
      />

      {/* Right-Click Folder Tree Context Menu: folders on this PC (a local library's, or this PC's in All photos) */}
      <FolderContextMenu
        position={folderMenuPos}
        folderPath={contextFolderRel}
        onClose={() => setFolderMenuPos(null)}
        onRevealFolder={!contextFolderHere ? undefined : () => {
          const { root, rel } = contextFolderHere;
          // Explorer wants one kind of separator
          const sep = root.includes("\\") ? "\\" : "/";
          lib.handleRevealInFileManager(rel ? `${root.replace(/[\\/]+$/, "")}${sep}${rel.replace(/\//g, sep)}` : root);
        }}
        onCreateSubfolder={!contextFolderHere ? undefined : () => {
          setNewFolderRoot(contextFolderHere.root);
          setRenameFolderFrom(null);
          setNewFolderInput(contextFolderHere.rel ? `${contextFolderHere.rel}/` : "");
          setIsNewFolderModalOpen(true);
        }}
        onRenameFolder={!contextFolderHere?.rel || !access.edit ? undefined : () => {
          setNewFolderRoot(contextFolderHere.root);
          setRenameFolderFrom(contextFolderHere.rel);
          setNewFolderInput(contextFolderHere.rel);
          setIsNewFolderModalOpen(true);
        }}
        onDeleteFolder={!contextFolderHere?.rel || !access.edit || contextFolderTotal > 0 ? undefined : async () => {
          const { root, rel } = contextFolderHere;
          await lib.handleDeleteEmptyFolder(root, rel);
          lib.refreshFolderList();
        }}
      />

      <NewFolderModal
        isNewFolderModalOpen={isNewFolderModalOpen}
        setIsNewFolderModalOpen={setIsNewFolderModalOpen}
        newFolderInput={newFolderInput}
        setNewFolderInput={setNewFolderInput}
        mode={renameFolderFrom !== null ? "rename" : "create"}
        onCreate={async (relativePath) => {
          if (renameFolderFrom !== null && newFolderRoot) await lib.handleRenameFolder(newFolderRoot, renameFolderFrom, relativePath);
          else await lib.handleCreateSubfolder(relativePath, newFolderRoot ?? undefined);
          lib.refreshFolderList();
        }}
      />


      {/* Live Operation Progress Modal (Folder Scan, Reprocess & Ollama Model Pull) */}
      <OperationProgressModal
        isOpen={Boolean(
          lib.isScanningFolder || lib.scanProgress || lib.ollamaPullProgress
        )}
        title={
          lib.ollamaPullProgress
            ? `Downloading the caption model (${lib.ollamaPullProgress.model})`
            : lib.progressTitle ?? "Loading the library"
        }
        stage={
          lib.ollamaPullProgress
            ? lib.ollamaPullProgress.status
            : lib.scanProgress?.stage || "Scanning directory & EXIF headers..."
        }
        currentFile={
          lib.ollamaPullProgress
            ? `${lib.ollamaPullProgress.completed_mb} MB / ${lib.ollamaPullProgress.total_mb} MB`
            : lib.scanProgress?.current_file
        }
        completed={
          lib.ollamaPullProgress
            ? lib.ollamaPullProgress.percent
            : lib.scanProgress?.completed ?? 0
        }
        total={lib.ollamaPullProgress ? 100 : lib.scanProgress?.total ?? 0}
        onCancel={lib.handleCancelOperation}
        cancelLabel={lib.ollamaPullProgress ? "Cancel Download" : "Cancel"}
        showRate={!lib.ollamaPullProgress}
      />

      {/* Batch AI Post-Run Report Modal with 1-Click Retry Failures */}
      <AiBatchReportModal
        isOpen={Boolean(lib.aiBatchReport)}
        onClose={() => lib.setAiBatchReport(null)}
        succeededCount={lib.aiBatchReport?.succeededCount ?? 0}
        failures={lib.aiBatchReport?.failures ?? []}
        onRetryFailures={(failures) => {
          const retryPhotos = failures.map((f) => f.photo);
          lib.setAiBatchReport(null);
          lib.runBatchAiOnList(retryPhotos, { reanalyze: true });
        }}
      />

      {/* Session Activity Log Modal */}
      <SessionLogModal
        isOpen={lib.isSessionLogModalOpen}
        onClose={() => lib.setIsSessionLogModalOpen(false)}
        logs={lib.sessionLogs}
        onClearLogs={lib.clearSessionLogs}
      />

      {/* First-run / after-update welcome tour */}
      <WelcomeTour
        isOpen={welcome.isOpen}
        version={welcome.version}
        notes={welcome.notes}
        hidden={welcome.hidden}
        hasFolder={Boolean(lib.folder)}
        onClose={welcome.close}
        onOpenFolder={lib.handleOpenFolder}
      />

      <ShortcutsModal lib={lib} />

      <DuplicatesModal
        duplicates={lib.duplicates}
        photoByHash={lib.photoByHash}
        folder={lib.folder}
        onClose={() => lib.setDuplicates(null)}
        onStage={lib.stageDuplicates}
        confirmAction={lib.confirmAction}
      />

      <HighlightsModal
        highlights={lib.highlights}
        photoByHash={lib.photoByHash}
        onClose={() => lib.setHighlights(null)}
        onCount={lib.setHighlightsCount}
        onShowInGrid={lib.showHighlightsInGrid}
        onSaveAsAlbum={access.edit ? lib.saveHighlightsAsAlbum : undefined}
        onShareGallery={!platform.exports ? undefined : () => {
          if (!lib.highlights?.hashes) return;
          const { title, hashes } = lib.highlights;
          lib.setHighlights(null);
          lib.openGallery(title, hashes);
        }}
        onOpenPhoto={(hash) => {
          lib.showHighlightsInGrid();
          lib.setActiveHash(hash);
          lib.setSelectedHashes(new Set([hash]));
          lib.setIsLoupeOpen(true);
        }}
      />

      <GalleryModal
        target={lib.galleryTarget}
        onClose={() => lib.setGalleryTarget(null)}
        onCreate={lib.runGallery}
      />

      <ConfirmDialog />

      <ShareAlbumDialog album={shareAlbum} onClose={() => setShareAlbum(null)} />
      <FollowAlbumDialog
        album={followAlbum}
        onClose={() => setFollowAlbum(null)}
        onFollowed={() => {
          lib.setAutoMatchNotice(`Following “${followAlbum?.name}”: its photos are on their way.`);
          // The folder is a library of yours now: All photos lists it
          void lib.silentRescan();
        }}
      />
      <AdminPage isOpen={isAdminOpen} server={adminServer} onClose={() => setIsAdminOpen(false)} />
      {!isAdminOpen && <HealthBanner />}

      <RestoreModal
        target={lib.restoreTarget}
        busy={lib.backupBusy === "restore"}
        onClose={() => lib.setRestoreTarget(null)}
        onRestore={lib.runRestore}
      />

      <ImportModal
        isOpen={lib.importSource !== null}
        initialSource={lib.importSource ?? ""}
        defaultDest={lib.defaultImportDest}
        onClose={() => lib.setImportSource(null)}
        onImport={lib.runImport}
      />

      <SettingsModal
        isOpen={isSettingsOpen}
        initialSection={settingsSection}
        onClose={() => setIsSettingsOpen(false)}
        lib={lib}
        onOpenWelcomeTour={welcome.open}
        updater={updater}
      />

      {!welcome.isOpen && <UpdateBanner updater={updater} />}


      <CommitModal
        isOpen={lib.isCommitModalOpen}
        onClose={() => lib.setIsCommitModalOpen(false)}
        stagedPhotos={lib.stagedPhotos}
        setPhotos={lib.setPhotos}
        smartRenameOnCommit={lib.smartRenameOnCommit}
        setSmartRenameOnCommit={lib.setSmartRenameOnCommit}
        handleDismissAllStaged={lib.handleDismissAllStaged}
        handleCommitAllStaged={lib.handleCommitAllStaged}
      />

      <HealthXmpModal
        isOpen={lib.isHealthModalOpen}
        onClose={() => lib.setIsHealthModalOpen(false)}
        healthStats={lib.healthStats}
        isExportingXmp={lib.isExportingXmp}
        handlePruneCache={lib.handlePruneCache}
        handleForgetMissing={lib.handleForgetMissing}
        handleExportXmp={lib.handleExportXmp}
      />

      <FaceMatchReviewModal
        isOpen={Boolean(lib.faceReviewPerson)}
        initialPerson={lib.faceReviewPerson}
        onClose={() => {
          lib.setFaceReviewPerson(null);
          // Confirmed faces sharpen each person's profile, so the suggestions themselves may have changed
          lib.refreshPeople();
        }}
        people={lib.people}
        pendingCounts={lib.pendingFaceCounts}
        reducePendingCount={lib.reducePendingCount}
        setPhotos={lib.setPhotos}
        refreshPeople={lib.refreshPeople}
        folder={lib.folder}
        onRenamePerson={lib.handleRenamePerson}
        onSetPersonHidden={lib.handleSetPersonHidden}
        onSetPersonStarred={lib.handleSetPersonStarred}
        onOpenPhoto={(hash) => {
          if (!lib.photos.some((p) => p.hash === hash)) return false;
          setReviewPhoto(hash);
          lib.setActiveHash(hash);
          lib.setIsLoupeOpen(true);
          return true;
        }}
        onShowPhotos={(person) => {
          lib.setFaceReviewPerson(null);
          lib.setPeopleFilter({ person });
          if (lib.viewMode === "collections") lib.setViewMode("people");
        }}
      />

      <ProfilePicturePicker
        person={coverPickerPerson}
        currentCover={lib.people.find((p) => p.name === coverPickerPerson)?.cover_thumb ?? ""}
        onPick={(faceId) => (coverPickerPerson ? lib.handleSetPersonCover(coverPickerPerson, faceId) : Promise.resolve())}
        onClose={() => setCoverPickerPerson(null)}
      />

      <ExportModal
        isOpen={lib.exportTargets !== null}
        toZip={platform.browserDownloads}
        count={lib.exportTargets?.length ?? 0}
        defaultDir={platform.localFiles && lib.folder ? `${lib.folder.replace(/[\\/]+$/, "")}\\Export` : exportDir}
        onClose={() => lib.setExportTargets(null)}
        onExport={lib.runExport}
      />

      <LoupeModal
        isOpen={lib.isLoupeOpen}
        onClose={() => lib.setIsLoupeOpen(false)}
        activePhoto={lib.activePhoto}
        visiblePhotos={reviewPhoto && lib.activePhoto ? [lib.activePhoto] : lib.visiblePhotos}
        setActiveHash={lib.setActiveHash}
        setSelectedHashes={lib.setSelectedHashes}
        autoAdvance={lib.autoAdvance}
        navigateByOffset={navigateByOffset}
        handleSetFlag={onShown.setFlag}
        handleBatchStageMove={onShown.stageMove}
        handleRejectToTrash={onShown.reject}
        handleBatchRate={onShown.rate}
        handleSetColorLabel={onShown.colorLabel}
        handleToggleBasketSelection={onShown.pin}
        handleRotateSelection={onShown.rotate}
        handleAiAnalyzeSingle={lib.handleAiAnalyzeSingle}
        faces={{
          selectedFaceId: lib.selectedFaceId,
          setSelectedFaceId: lib.setSelectedFaceId,
          faceNameInput: lib.faceNameInput,
          setFaceNameInput: lib.setFaceNameInput,
          isDrawingFace: lib.isDrawingFace,
          setIsDrawingFace: lib.setIsDrawingFace,
          drawnBox: lib.drawnBox,
          setDrawnBox: lib.setDrawnBox,
          handleSaveFaceAndAutomatch: lib.handleSaveFaceAndAutomatch,
          handleClearFace: lib.handleClearFace,
          personNames: lib.people.map((p) => p.name),
        }}
      />
    </div>
  );
}
