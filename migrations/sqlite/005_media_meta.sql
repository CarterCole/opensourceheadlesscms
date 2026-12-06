-- Media uploads: storage key, image dimensions, resized variants and alt text.
ALTER TABLE _cms_media ADD COLUMN path TEXT NOT NULL DEFAULT '';
ALTER TABLE _cms_media ADD COLUMN width INTEGER;
ALTER TABLE _cms_media ADD COLUMN height INTEGER;
ALTER TABLE _cms_media ADD COLUMN sizes TEXT NOT NULL DEFAULT '{}';
ALTER TABLE _cms_media ADD COLUMN alt TEXT;
