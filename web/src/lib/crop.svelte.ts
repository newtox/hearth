export type CropShape = 'circle' | 'square' | 'banner';

type Pending = { file: File; url: string; shape: CropShape; resolve: (file: File | null) => void };

export const crop = $state<{ current: Pending | null }>({ current: null });

/**
 * Opens the cropper for the image and resolves with the cropped file, or null if cancelled.
 * Opening another one cancels the current one.
 */
export function cropImage(file: File, shape: CropShape) {
  crop.current?.resolve(null);
  return new Promise<File | null>((resolve) => {
    const url = URL.createObjectURL(file);
    crop.current = {
      file,
      url,
      shape,
      resolve: (result) => {
        URL.revokeObjectURL(url);
        crop.current = null;
        resolve(result);
      },
    };
  });
}

/** Takes the file chosen in a file input and crops it. Clears the input, so the same file can be picked again. */
export async function pickImage(e: Event, shape: CropShape) {
  const input = e.target as HTMLInputElement;
  const file = input.files?.[0];
  input.value = '';
  return file ? cropImage(file, shape) : null;
}
