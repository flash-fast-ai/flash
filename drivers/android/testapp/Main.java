package dev.flash.testapp;

import android.app.Activity;
import android.app.AlertDialog;
import android.content.Intent;
import android.os.Bundle;
import android.text.Editable;
import android.text.InputFilter;
import android.text.InputType;
import android.text.TextWatcher;
import android.view.View;
import android.view.WindowManager;
import android.webkit.WebView;
import android.widget.Button;
import android.widget.EditText;
import android.widget.LinearLayout;
import android.widget.Switch;
import android.widget.TextView;

/** One screen with what is hard for a driver; `e2e.py` uses it. */
public class Main extends Activity {
    static final String PAGE = "<body style='font-size:20px'><input id=web placeholder='Web name'>"
            + "<input id=webpin type=password aria-label='Web secret'>"
            + "<p><a href='#there'>A link</a> <button onclick=\"out.textContent='got '+web.value+'/'"
            + "+webpin.value.length\">Send</button><p id=out>nothing</p></body>";

    TextView status;

    @Override
    protected void onCreate(Bundle state) {
        super.onCreate(state);
        LinearLayout all = new LinearLayout(this);
        all.setOrientation(LinearLayout.VERTICAL);
        all.setFitsSystemWindows(true);
        all.setFocusableInTouchMode(true); // No field has the focus at first.
        setContentView(all);

        status = new TextView(this);
        status.setId(R.id.status);
        status.setText("ready");
        all.addView(status);

        field(all, R.id.name, "Name", InputType.TYPE_CLASS_TEXT);
        EditText secret = field(all, R.id.secret, "Password",
                InputType.TYPE_CLASS_TEXT | InputType.TYPE_TEXT_VARIATION_PASSWORD);

        LinearLayout row = new LinearLayout(this);
        all.addView(row);
        EditText[] digits = new EditText[4];
        for (int i = 3; i >= 0; i--) {
            EditText next = i == 3 ? null : digits[i + 1];
            digits[i] = new EditText(this);
            digits[i].setId(R.id.digit);
            digits[i].setHint("d" + (i + 1));
            digits[i].setInputType(InputType.TYPE_CLASS_NUMBER);
            digits[i].setFilters(new InputFilter[] {new InputFilter.LengthFilter(1)});
            digits[i].addTextChangedListener(new TextWatcher() {
                public void beforeTextChanged(CharSequence s, int a, int b, int c) {}
                public void onTextChanged(CharSequence s, int a, int b, int c) {}
                public void afterTextChanged(Editable s) {
                    if (s.length() == 1 && next != null) next.requestFocus();
                }
            });
            row.addView(digits[i], 0);
        }

        LinearLayout buttons = new LinearLayout(this);
        all.addView(buttons);
        button(buttons, "Show", v -> {
            secret.setTransformationMethod(null);
            status.setText("secret has " + secret.length());
        });
        button(buttons, "Ask", v -> new AlertDialog.Builder(this).setMessage("Are you sure?")
                .setPositiveButton("Yes", (d, i) -> status.setText("yes")).show());
        button(buttons, "Protect", v -> getWindow().addFlags(WindowManager.LayoutParams.FLAG_SECURE))
                .setOnLongClickListener(v -> {
                    status.setText("held");
                    return true;
                });
        Switch agree = new Switch(this);
        agree.setId(R.id.agree);
        agree.setText("Agree");
        buttons.addView(agree);

        WebView web = new WebView(this);
        web.getSettings().setJavaScriptEnabled(true);
        web.loadDataWithBaseURL("https://localhost/", PAGE, "text/html", "UTF-8", null);
        all.addView(web, new LinearLayout.LayoutParams(-1, 0, 1));
        onNewIntent(getIntent());
    }

    @Override
    protected void onNewIntent(Intent intent) {
        if (intent.getData() != null) status.setText("link " + intent.getData());
    }

    EditText field(LinearLayout to, int id, String hint, int type) {
        EditText e = new EditText(this);
        e.setId(id);
        e.setHint(hint);
        e.setInputType(type);
        to.addView(e);
        return e;
    }

    Button button(LinearLayout to, String text, View.OnClickListener action) {
        Button b = new Button(this);
        b.setText(text);
        b.setAllCaps(false);
        b.setOnClickListener(action);
        to.addView(b);
        return b;
    }
}
