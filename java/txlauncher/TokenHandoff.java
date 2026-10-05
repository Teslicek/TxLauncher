package txlauncher;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.nio.charset.StandardCharsets;

/**
 * Starts the game with the access token read from standard input instead of the command line,
 * so the token never appears in the process list, crash logs or profiler recordings.
 * Arguments: the game's main class, then the game's arguments with the placeholder in place of the token.
 */
public final class TokenHandoff {

    private static final String PLACEHOLDER = "TXLAUNCHER-ACCESS-TOKEN";

    private TokenHandoff() {
    }

    public static void main(String[] args) throws Throwable {
        if (args.length == 0)
            throw new IllegalArgumentException("TokenHandoff needs the game's main class as its first argument");

        String   token = readToken(System.in);
        String[] game  = new String[args.length - 1];

        for (int index = 1; index < args.length; index ++)
            game[index - 1] = args[index].replace(PLACEHOLDER, token);

        Method main = Class.forName(args[0]).getMethod("main", String[].class);

        try {
            main.invoke(null, (Object) game);
        } catch (InvocationTargetException exception) {
            throw exception.getCause();
        }
    }

    private static String readToken(InputStream input) throws IOException {
        ByteArrayOutputStream token = new ByteArrayOutputStream();

        while (true) {
            int next = input.read();

            if (next == -1)
                throw new IllegalStateException("The launcher closed standard input before sending the access token");

            if (next == '\n')
                break;

            if (next != '\r')
                token.write(next);
        }

        return new String(token.toByteArray(), StandardCharsets.UTF_8);
    }
}
