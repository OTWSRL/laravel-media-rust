import { expect, test, type Browser, type Page } from '@playwright/test';
import { crc32, deflateSync } from 'node:zlib';
import { PASSWORD } from '../playwright.config';

/** Names no other test of this run uses. */
const run = Date.now().toString(36);

async function signIn(page: Page, email: string) {
    await page.goto('/admin');
    await page.getByLabel('Email Address').fill(email);
    await page.getByLabel('Password').fill(PASSWORD);
    await page.getByRole('button', { name: 'Log In' }).click();
    await expect(page.getByRole('heading', { name: 'Dashboard', level: 1 })).toBeVisible();
}

/** A page of someone else, in a browser of their own. */
async function pageOf(browser: Browser, email: string): Promise<Page> {
    const context = await browser.newContext();
    const page = await context.newPage();
    await signIn(page, email);

    return page;
}

/** A PNG of one colour, `width` by `height`. */
function png(width: number, height: number): Buffer {
    const chunk = (kind: string, data: Buffer) => {
        const body = Buffer.concat([Buffer.from(kind, 'latin1'), data]);
        const length = Buffer.alloc(4);
        length.writeUInt32BE(data.length);
        const sum = Buffer.alloc(4);
        sum.writeUInt32BE(crc32(body) >>> 0);
        return Buffer.concat([length, body, sum]);
    };
    const header = Buffer.alloc(13);
    header.writeUInt32BE(width, 0);
    header.writeUInt32BE(height, 4);
    header.set([8, 2, 0, 0, 0], 8);
    const row = Buffer.concat([Buffer.from([0]), Buffer.alloc(width * 3, 0x66)]);
    const rows = Buffer.concat(Array.from({ length: height }, () => row));

    return Buffer.concat([
        Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
        chunk('IHDR', header),
        chunk('IDAT', deflateSync(rows)),
        chunk('IEND', Buffer.alloc(0)),
    ]);
}

const PDF = Buffer.from('%PDF-1.4\n1 0 obj\n<< /Type /Catalog >>\nendobj\ntrailer\n<< /Root 1 0 R >>\n%%EOF\n');
const HTML = Buffer.from('<!DOCTYPE html><html><body><script>window.pwned = 1</script></body></html>');

/** Uploads files on the library's upload screen, and waits until each has its answer. */
async function upload(page: Page, files: { name: string; buffer: Buffer }[]) {
    await page.goto('/admin/media/new');
    await expect(page.getByRole('heading', { name: 'Upload New Media', level: 1 })).toBeVisible();
    await expect(page.getByText('Drop files to upload')).toBeVisible();
    await page.locator('.admin-upload input[type=file]').setInputFiles(
        files.map((file) => ({ name: file.name, mimeType: 'application/octet-stream', buffer: file.buffer })),
    );
    await expect(page.locator('.admin-uploads li')).toHaveCount(files.length);
    // A large picture's sizes are made as it is uploaded here, where there is no worker, by a
    // binary built for tests: that takes seconds.
    await expect(page.locator('.admin-uploads progress')).toHaveCount(0, { timeout: 45_000 });
}

/** What the browser says is wrong: an error, or something the page's policy stopped. */
function problemsOf(page: Page): string[] {
    const problems: string[] = [];
    page.on('console', (message) => {
        if (['error', 'warning'].includes(message.type())) problems.push(message.text());
    });
    page.on('pageerror', (error) => problems.push(String(error)));

    return problems;
}

/** Whether a picture on the page was fetched and could be drawn, and how wide it really is. */
const drawn = (picture: HTMLImageElement) => (picture.complete ? picture.naturalWidth : 0);

/** The Visual tab's text: TinyMCE keeps it in a frame of its own. */
const visualOf = (page: Page) => page.frameLocator('iframe.tox-edit-area__iframe').locator('body');

test('a picture is uploaded, resized, shown in the grid and the table, described and deleted', async ({ page }) => {
    const problems = problemsOf(page);
    await signIn(page, 'editor@example.test');
    await expect(page.getByRole('link', { name: 'Media', exact: true }).first()).toBeVisible();

    await upload(page, [
        { name: `Sea ${run}.PNG`, buffer: png(1200, 900) },
        { name: `paper-${run}.pdf`, buffer: PDF },
        { name: `page-${run}.jpg`, buffer: HTML },
        { name: `drawing-${run}.svg`, buffer: Buffer.from('<svg xmlns="http://www.w3.org/2000/svg"/>') },
    ]);
    const lines = page.locator('.admin-uploads li');
    await expect(lines.nth(0).getByRole('link', { name: 'Edit' })).toBeVisible();
    await expect(lines.nth(0).locator('img')).toBeVisible();
    await expect(lines.nth(1).getByRole('link', { name: 'Edit' })).toBeVisible();
    await expect(lines.nth(2)).toContainText('is not the type of file its name says it is');
    await expect(lines.nth(3)).toContainText('Sorry, you are not allowed to upload this file type.');

    // The grid: the two that were taken and neither of the refused, the picture drawn from a
    // smaller copy of it that was made for the purpose.
    await page.goto(`/admin/media?s=${run}`);
    await expect(page.getByRole('heading', { name: 'Media', level: 1 })).toBeVisible();
    await expect(page.locator('.admin-grid .admin-tile')).toHaveCount(2);
    const tile = page.getByRole('link', { name: `Edit Sea ${run}` });
    await expect.poll(() => tile.locator('img').evaluate(drawn)).toBeGreaterThan(0);
    expect(await tile.locator('img').evaluate(drawn)).toBeLessThan(1200);
    // The file was given a name of the library's own making.
    await expect(tile.locator('img')).toHaveAttribute('src', new RegExp(`/storage/.*sea-${run}[^/]*\\.png$`));

    // The table names who uploaded it.
    await page.getByRole('link', { name: 'List view' }).click();
    const row = page.getByRole('row', { name: new RegExp(`Sea ${run}`) });
    await expect(row).toContainText('Eve Editor');
    await expect(row).toContainText(`sea-${run}.png`);

    // Its own screen: the picture, its text, and what the library knows of it.
    await row.getByRole('link', { name: `Edit Sea ${run}` }).click();
    await expect(page.getByRole('heading', { name: 'Edit Media File', level: 1 })).toBeVisible();
    await expect(page.locator('.admin-attachment img')).toBeVisible();
    await expect(page.getByLabel('Dimensions')).toHaveValue('1200 by 900 pixels');
    await page.getByLabel('Alternative Text').fill('Two chairs by the sea');
    await page.getByLabel('Caption').fill('The <b>beach</b> in June');
    await page.getByRole('button', { name: 'Update Media File' }).click();
    await expect(page.getByText('Media file updated.')).toBeVisible();
    await page.reload();
    await expect(page.getByLabel('Alternative Text')).toHaveValue('Two chairs by the sea');
    await expect(page.getByLabel('Caption')).toHaveValue('The <b>beach</b> in June');
    const address = await page.getByLabel('File URL').inputValue();
    expect((await page.request.get(address)).status()).toBe(200);

    // Deleted for good: the row, and the file at its address.
    page.once('dialog', (dialog) => void dialog.accept());
    await page.getByRole('button', { name: 'Delete permanently' }).click();
    await expect(page.getByText('Media file permanently deleted.')).toBeVisible();
    await expect(page.getByRole('link', { name: `Edit Sea ${run}` })).toHaveCount(0);
    expect((await page.request.get(address)).status()).toBe(404);

    expect(problems.filter((problem) => !problem.includes('422'))).toEqual([]);
});

test('the table opens with the latest file first, and the first click on "Date" turns it round', async ({ page }) => {
    await signIn(page, 'editor@example.test');
    // In the order they are uploaded in, which isn't the one of their names.
    const added = ['b', 'c', 'a'].map((name) => `${name}-dated-${run}`);
    await upload(page, added.map((name) => ({ name: `${name}.pdf`, buffer: PDF })));
    const latestFirst = [...added].reverse();
    await page.goto(`/admin/media?mode=list&s=dated-${run}`);
    const names = page.locator('.wp-list-table .row-title');
    const date = page.getByRole('columnheader', { name: 'Date' });
    await expect(names).toHaveText(latestFirst);
    await expect(date).toHaveAttribute('aria-sort', 'descending');

    await date.getByRole('link').click();
    await expect(page).toHaveURL(/orderby=date&order=asc/);
    await expect(names).toHaveText(added);
    await expect(date).toHaveAttribute('aria-sort', 'ascending');

    // From another column, "Date" begins with the latest again, by keyboard too.
    await page.getByRole('columnheader', { name: 'File', exact: true }).getByRole('link').click();
    await expect(names).toHaveText([...added].sort());
    await expect(date).not.toHaveAttribute('aria-sort');
    await expect(date.getByRole('link')).toHaveAccessibleName('Date Sort descending.');
    await date.getByRole('link').focus();
    await page.keyboard.press('Enter');
    await expect(page).toHaveURL(/orderby=date&order=desc/);
    await expect(names).toHaveText(latestFirst);
});

test('the box another package has on a file\'s page is saved with it, and its column is in the table', async ({ page }) => {
    const problems = problemsOf(page);
    await signIn(page, 'editor@example.test');
    await upload(page, [{ name: `Lake ${run}.png`, buffer: png(40, 30) }]);
    await page.locator('.admin-uploads li').getByRole('link', { name: 'Edit' }).click();
    await expect(page.getByRole('heading', { name: 'Edit Media File', level: 1 })).toBeVisible();

    const credit = page.getByRole('group', { name: 'Credit', exact: true });
    const update = page.getByRole('button', { name: 'Update Media File' });
    await credit.getByLabel('Licence').selectOption('Creative Commons, with the name');
    await page.getByLabel('Caption').fill('A lake');
    await update.click();
    await expect(credit.getByText('This licence asks for the name of whoever made it.')).toBeVisible();
    // Nothing was saved, and what was typed is there still, in the box and beside it.
    await expect(credit.getByLabel('Licence')).toHaveValue('cc-by');
    await expect(page.getByLabel('Caption')).toHaveValue('A lake');
    await credit.getByLabel('Made by').fill('Ann <i>of the lake</i>');
    await update.click();
    await expect(page.getByText('Media file updated.')).toBeVisible();
    await page.reload();
    await expect(credit.getByLabel('Made by')).toHaveValue('Ann <i>of the lake</i>');
    await expect(page.getByLabel('Caption')).toHaveValue('A lake');

    await page.goto(`/admin/media?mode=list&s=Lake+${run}`);
    await expect(page.getByRole('columnheader', { name: 'Made by' })).toBeVisible();
    await expect(page.getByRole('row', { name: new RegExp(`Lake ${run}`) })).toContainText('Ann <i>of the lake</i>');
    await page.getByRole('link', { name: 'Grid view' }).click();
    await expect(page.locator('.admin-grid .admin-tile')).toHaveCount(1);
    await expect(page.getByText('Made by')).toHaveCount(0);

    expect(problems.filter((problem) => !problem.includes('422'))).toEqual([]);
});

test('Add Media puts a picture of the library into a text, and an author\'s saved text keeps it and nothing more', async ({ page }) => {
    const problems = problemsOf(page);
    await signIn(page, 'author@example.test');
    await upload(page, [{ name: `view-${run}.png`, buffer: png(1200, 900) }]);

    await page.goto('/admin/notes/new');
    await expect(page.getByRole('heading', { name: 'Add Note', level: 1 })).toBeVisible();
    const visual = visualOf(page);
    await expect(visual).toBeVisible();
    await page.getByLabel('Title').fill(`With a picture ${run}`);
    await visual.click();
    await page.keyboard.type('Before. ');

    await page.getByRole('button', { name: 'Add Media' }).click();
    const dialog = page.getByRole('dialog', { name: 'Add Media' });
    await dialog.getByLabel('Search media').fill(`view-${run}`);
    await dialog.getByRole('button', { name: `view-${run}`, exact: true }).click();
    await expect(dialog.getByText('1200 by 900 pixels')).toBeVisible();
    await expect(dialog.getByLabel('Size')).toHaveValue('medium');
    await dialog.getByLabel('Alt Text').fill('A view of the sea');
    await dialog.getByLabel('Alignment').selectOption('left');
    await dialog.getByRole('button', { name: 'Insert into post' }).click();
    await expect(dialog).toHaveCount(0);

    // In the text: the medium copy, by its real measures, as WordPress writes a picture.
    const placed = visual.locator('img');
    await expect(placed).toHaveClass(/^alignleft size-medium wp-image-\d+$/);
    await expect(placed).toHaveAttribute('width', '300');
    await expect(placed).toHaveAttribute('height', '225');
    await expect.poll(() => placed.evaluate(drawn)).toBe(300);

    // On the Text tab the author adds what a filter is for.
    await page.getByRole('tab', { name: 'Text' }).click();
    const source = page.locator('textarea.admin-editor-source');
    const written = await source.inputValue();
    await source.fill(
        `${written}<img class="alignright pwn size-large wp-image-7 wp-image-x" src="/storage/none.png" onerror="window.pwned = 1" style="position:fixed">` +
            '<p class="alignleft pwn">A paragraph.</p>',
    );
    await page.getByRole('button', { name: 'Add Note' }).click();
    await expect(page.getByText('Note added.')).toBeVisible();
    await page.getByRole('link', { name: `Edit With a picture ${run}` }).click();
    await expect(page).toHaveURL(/\/admin\/notes\/\d+\/edit/);
    const id = /\/notes\/(\d+)\/edit/.exec(page.url())?.[1];

    // As a visitor sees it: the picture is there with its three classes, and of what was added
    // by hand only what a picture may carry.
    await page.goto(`/notes/${id}`);
    const pictures = page.locator('img');
    await expect(pictures).toHaveCount(2);
    await expect(pictures.nth(0)).toHaveClass(/^alignleft size-medium wp-image-\d+$/);
    await expect(pictures.nth(0)).toHaveAttribute('alt', 'A view of the sea');
    await expect.poll(() => pictures.nth(0).evaluate(drawn)).toBe(300);
    await expect(pictures.nth(1)).toHaveClass('alignright size-large wp-image-7');
    await expect(pictures.nth(1)).not.toHaveAttribute('onerror');
    await expect(pictures.nth(1)).not.toHaveAttribute('style');
    await expect(page.locator('.pwn')).toHaveCount(0);
    await expect(page.locator('p[class]')).toHaveCount(0);
    expect(await page.evaluate(() => (window as { pwned?: number }).pwned)).toBeUndefined();

    expect(problems.filter((problem) => !problem.includes('none.png') && !problem.includes('404'))).toEqual([]);
});

test('whoever may not upload has no library, and an author\'s file is their own', async ({ page, browser }) => {
    // An author's file.
    await signIn(page, 'author2@example.test');
    await upload(page, [{ name: `abes-${run}.png`, buffer: png(60, 60) }]);
    const edit = await page.locator('.admin-uploads').getByRole('link', { name: 'Edit' }).getAttribute('href');
    expect(edit).toMatch(/\/admin\/media\/\d+\/edit$/);

    // Another author sees it in the library, and may not open or delete it.
    const arts = await pageOf(browser, 'author@example.test');
    await arts.goto(`/admin/media?s=abes-${run}`);
    await expect(arts.locator('.admin-grid .admin-tile')).toHaveCount(1);
    await expect(arts.locator('.admin-grid .admin-tile img')).toBeVisible();
    await expect(arts.getByRole('link', { name: `Edit abes-${run}` })).toHaveCount(0);
    // It has no box in the grid and none in the table, and "Select all" ticks nothing there.
    await expect(arts.getByLabel(`Select abes-${run}`)).toHaveCount(0);
    await arts.goto(`/admin/media?mode=list&s=abes-${run}`);
    await expect(arts.getByRole('row').filter({ hasText: `abes-${run}` })).toHaveCount(1);
    await expect(arts.locator('tbody input[type=checkbox]')).toHaveCount(0);
    // Sent to be deleted all the same, it is refused, and the file stays.
    const proof = (await arts.context().cookies()).find((cookie) => cookie.name === 'XSRF-TOKEN');
    const refused = await arts.request.post('/admin/media/bulk', {
        headers: { 'X-XSRF-TOKEN': decodeURIComponent(proof?.value ?? ''), Origin: 'http://127.0.0.1:8961' },
        form: { action: 'delete', 'ids[]': /media\/(\d+)\/edit$/.exec(edit ?? '')?.[1] ?? '' },
    });
    expect(refused.status()).toBe(403);
    expect((await arts.goto(edit ?? ''))?.status()).toBe(403);
    await arts.context().close();

    // An editor may do both.
    const eves = await pageOf(browser, 'editor@example.test');
    expect((await eves.goto(edit ?? ''))?.status()).toBe(200);
    await expect(eves.getByRole('button', { name: 'Delete permanently' })).toBeVisible();
    await eves.context().close();

    // A contributor writes notes, and has no library: no menu item, no screen, no button.
    for (const email of ['contributor@example.test', 'subscriber@example.test']) {
        const theirs = await pageOf(browser, email);
        await expect(theirs.getByRole('link', { name: 'Media', exact: true })).toHaveCount(0);
        expect((await theirs.goto('/admin/media'))?.status()).toBe(403);
        expect((await theirs.goto('/admin/media/new'))?.status()).toBe(403);
        expect((await theirs.goto(edit ?? ''))?.status()).toBe(403);
        expect((await theirs.request.get('/admin/media/pick')).status()).toBe(403);
        if (email.startsWith('contributor')) {
            await theirs.goto('/admin/notes/new');
            await expect(visualOf(theirs)).toBeVisible();
            await expect(theirs.getByRole('button', { name: 'Add Media' })).toHaveCount(0);
        }
        await theirs.context().close();
    }
});

test('an administrator chooses where new files are kept, and a bucket is not added where it would not be saved', async ({ page, browser }) => {
    const problems = problemsOf(page);
    await signIn(page, 'admin@example.test');
    // It stands under Media, and shows beside the menu while the pointer is there.
    await page.locator('#adminmenu').getByRole('link', { name: 'Media', exact: true }).hover();
    await page.getByRole('link', { name: 'Media Settings' }).click();
    await expect(page.getByRole('heading', { name: 'Media Settings', level: 1 })).toBeVisible();

    // The list says where new files go: on a new site, where the server's environment says.
    const environment = page.getByRole('row', { name: /As the server is set up/ });
    const disk = page.getByRole('row', { name: /This server's disk/ });
    await expect(environment).toContainText('Stored here');
    await expect(disk).not.toContainText('Stored here');

    // This server's disk is not chosen by a click in the list: that says where it is chosen.
    await disk.hover();
    await disk.getByRole('button', { name: 'Store new files here' }).click();
    await expect(page.getByText("This server's disk is chosen on its own screen")).toBeVisible();
    await expect(disk).not.toContainText('Stored here');
    // Its own screen says what choosing it means, beside the box that chooses it. Saved with
    // the box empty, it chooses nothing; ticked, new files go there.
    await disk.getByRole('link', { name: /This server's disk/ }).click();
    const box = page.getByLabel("Store new files on this server's disk");
    await expect(page.getByText('is not found by the other copies and is lost with the container')).toBeVisible();
    await expect(box).not.toBeChecked();
    await page.getByRole('button', { name: 'Update storage' }).click();
    await expect(page.getByText('Tick the box to store new files on this server')).toBeVisible();
    await box.check();
    await page.getByRole('button', { name: 'Update storage' }).click();
    // The words about the box go as the form is sent. This is said once it is saved.
    await expect(page.getByText('Storage updated.')).toBeVisible();
    await expect(page.getByText('Tick the box to store new files on this server')).toHaveCount(0);
    await page.goto('/admin/media-settings');
    await expect(disk).toContainText('Stored here since');
    await expect(environment).not.toContainText('Stored here');
    await upload(page, [{ name: `kept-${run}.png`, buffer: png(60, 60) }]);
    await page.goto('/admin/media-settings');
    await expect(disk.getByRole('cell').nth(3)).toHaveText('1');
    await environment.hover();
    await environment.getByRole('button', { name: 'Store new files here' }).click();
    await expect(environment).toContainText('Stored here');
    await expect(disk).not.toContainText('Stored here since');

    if ((process.env.E2E_DATABASE ?? 'sqlite') === 'sqlite') {
        // With the site's database in SQLite the library keeps its files on this server's disk
        // and in no bucket: the screen says why in its first row, and has no way to add one.
        const why = page.getByRole('row', { name: /with SQLite the library keeps its files on this server's disk only/ });
        await expect(why).toContainText('lets one writer in at a time');
        await expect(why).toContainText('No bucket is added here');
        await expect(page.getByRole('link', { name: 'Add Storage' })).toHaveCount(0);
        expect((await page.goto('/admin/media-settings/new'))?.status()).toBe(404);
        await page.goto('/admin/media-settings');
        await expect(page.locator('tbody tr')).toHaveCount(3);
    } else {
        // A bucket's form: the keys are typed into boxes that show nothing, and an address that
        // leads to a machine's own service is refused in words, with nothing saved and nothing
        // that was typed into those boxes sent back.
        await page.getByRole('link', { name: 'Add Storage' }).click();
        await expect(page.getByRole('heading', { name: 'Add Storage', level: 1 })).toBeVisible();
        await page.getByLabel('Service').selectOption('other');
        await page.getByLabel('Bucket (required)').fill('some-bucket');
        await page.getByLabel('Address', { exact: true }).fill('https://169.254.169.254');
        await expect(page.getByLabel('Secret access key')).toHaveAttribute('type', 'password');
        await expect(page.getByLabel('Access key ID')).toHaveAttribute('type', 'password');
        await page.getByLabel('Access key ID').fill('AKIAEXAMPLEKEY');
        await page.getByLabel('Secret access key').fill('a-secret-nobody-has');
        await page.getByRole('button', { name: 'Add Storage' }).click();
        await expect(page.getByText('It has to name its host by a name')).toBeVisible();
        await expect(page.getByLabel('Secret access key')).toHaveValue('');
        expect(await page.content()).not.toContain('a-secret-nobody-has');
        // Files that are private have no public address, and the box says who can open them.
        await expect(page.getByText('Whoever has that address can open the file')).toBeVisible();
        await page.getByLabel('Files are private').check();
        await page.getByLabel('Address', { exact: true }).fill('https://storage.example.com');
        await page.getByLabel('Public address').fill('https://cdn.example.com');
        await page.getByLabel('Access key ID').fill('AKIAEXAMPLEKEY');
        await page.getByLabel('Secret access key').fill('a-secret-nobody-has');
        await page.getByRole('button', { name: 'Add Storage' }).click();
        await expect(page.getByText('nothing can stand in front of it')).toBeVisible();
        await expect(page.getByLabel('Files are private')).toBeChecked();
        await page.goto('/admin/media-settings');
        await expect(page.locator('tbody tr')).toHaveCount(2);
    }

    // An editor has no such screen.
    const eves = await pageOf(browser, 'editor@example.test');
    await expect(eves.getByRole('link', { name: 'Media Settings' })).toHaveCount(0);
    expect((await eves.goto('/admin/media-settings'))?.status()).toBe(403);
    await eves.context().close();

    expect(
        problems.filter((problem) => !problem.includes('422') && !problem.includes('403') && !problem.includes('404')),
    ).toEqual([]);
});
