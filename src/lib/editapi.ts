// The commands of the picture tools in the app process (src-tauri/src/edit.rs). The window names a
// page, the place of a picture in its page and the token it was given for it, and boxes in points; it
// never names a file: the file of a replacement is picked in a dialog that the app process opens.

import { invoke } from "@tauri-apps/api/core";
import type { Picture, PictureToolsApi, Replaced } from "./edit";

export const editApi: PictureToolsApi = {
  listPictures(doc, page) {
    return invoke<Picture[]>("list_pictures", { doc, page });
  },
  movePicture(doc, page, index, token, dx, dy) {
    return invoke<Picture>("move_picture", { doc, page, index, token, dx, dy });
  },
  resizePicture(doc, page, index, token, rect) {
    return invoke<Picture>("resize_picture", { doc, page, index, token, rect });
  },
  deletePicture(doc, page, index, token) {
    return invoke<number>("delete_picture", { doc, page, index, token });
  },
  replacePicture(doc, page, index, token) {
    return invoke<Replaced | null>("replace_picture", { doc, page, index, token });
  },
};
