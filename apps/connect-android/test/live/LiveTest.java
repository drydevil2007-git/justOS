package dev.justos.connect;

import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.HashMap;
import java.util.Map;
import org.json.JSONObject;

/**
 * Talks to a real justOS (a VM with port 47801 forwarded) as the phone
 * would: pairs (the code comes from a file the test harness writes), sends
 * the clipboard, a link and a file, and waits for the file to be taken.
 * Usage: LiveTest <host> <port> <file with the code> <file to send> [seconds to wait for a file from the computer]
 */
public final class LiveTest {
    public static void main(String[] a) throws Exception {
        Map<String, byte[]> tokens = new HashMap<>();
        Link.TokenStore store = new Link.TokenStore() {
            public byte[] token(String id) { return tokens.get(id); }
            public void putToken(String id, String name, byte[] t) { tokens.put(id, t); }
            public void forgetToken(String id) { tokens.remove(id); }
        };
        Path codeFile = Path.of(a[2]);
        String id = System.getenv().getOrDefault("LIVE_ID", "live-test");
        String me = System.getenv().getOrDefault("LIVE_NAME", "LiveTest");
        Link l = Link.connect(a[0], Integer.parseInt(a[1]), id, me, store, name -> {
            System.out.println("pairing with " + name + ", waiting for the code");
            for (int i = 0; i < 600; i++) {
                if (Files.exists(codeFile)) {
                    String c;
                    try { c = Files.readString(codeFile).trim(); } catch (java.io.IOException e) { c = ""; }
                    if (c.length() == 6) return c;
                }
                Thread.sleep(500);
            }
            return null;
        });
        System.out.println("connected to " + l.pcName + " " + l.screenW + "x" + l.screenH);
        java.util.concurrent.BlockingQueue<String> done = new java.util.concurrent.LinkedBlockingQueue<>();
        java.util.concurrent.BlockingQueue<String> fromPc = new java.util.concurrent.LinkedBlockingQueue<>();
        String[] incoming = {null};
        long[] got = {0};
        Thread reader = new Thread(() -> {
            try {
                l.readLoop((type, p) -> {
                    if (type == Protocol.FILE_DONE) done.add(new String(p, StandardCharsets.UTF_8));
                    // A file from the computer: counted, then acknowledged.
                    if (type == Protocol.FILE_BEGIN) { incoming[0] = new JSONObject(new String(p, StandardCharsets.UTF_8)).getString("name"); got[0] = 0; }
                    if (type == Protocol.FILE_DATA) got[0] += p.length;
                    if (type == Protocol.OPEN) System.out.println("OPEN_FROM_PC " + new String(p, StandardCharsets.UTF_8));
                    if (type == Protocol.FILE_END) {
                        l.sendJson(Protocol.FILE_DONE, new JSONObject().put("name", incoming[0]).put("ok", true));
                        fromPc.add(incoming[0] + " " + got[0]);
                    }
                });
            } catch (Exception e) {
                System.out.println("reader: " + e.getMessage());
            }
        });
        reader.start();
        l.send(Protocol.CLIP, Protocol.utf8("hello from the phone"));
        String url = SendActivity_linkIn("Look at this https://example.com/page?x=1");
        System.out.println("link: " + url);
        l.send(Protocol.CLIP, Protocol.utf8(url));
        l.send(Protocol.OPEN, Protocol.utf8(url));
        byte[] data = Files.readAllBytes(Path.of(a[3]));
        String name = Path.of(a[3]).getFileName().toString();
        l.sendJson(Protocol.FILE_BEGIN, new JSONObject().put("name", name).put("size", data.length));
        for (int off = 0; off < data.length; off += Protocol.CHUNK) {
            int n = Math.min(Protocol.CHUNK, data.length - off);
            byte[] chunk = java.util.Arrays.copyOfRange(data, off, off + n);
            l.send(Protocol.FILE_DATA, chunk);
        }
        l.send(Protocol.FILE_END, null);
        String r = done.poll(60, java.util.concurrent.TimeUnit.SECONDS);
        System.out.println("FILE_DONE " + r);
        l.sendJson(Protocol.BATTERY, new JSONObject().put("level", 77).put("charging", true));
        Thread.sleep(3000);
        if (a.length > 4) {
            // Waits for a file the computer sends (Files' "Invia al telefono").
            System.out.println("waiting for a file from the computer");
            String f = fromPc.poll(Integer.parseInt(a[4]), java.util.concurrent.TimeUnit.SECONDS);
            System.out.println("FROM_PC " + f);
        }
        l.close();
        System.out.println(r != null && r.contains("\"ok\":true") ? "LIVE OK" : "LIVE FAILED");
    }

    // SendActivity is an Activity: its pure helper, copied.
    static String SendActivity_linkIn(String text) {
        java.util.regex.Matcher m = java.util.regex.Pattern.compile("https?://\\S+").matcher(text);
        String last = null;
        while (m.find()) last = m.group();
        return last;
    }
}
