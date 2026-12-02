(ns format-templates)

(defn sort-text {:t/sig '[:-> string?]} []
  (let [index 7]
    (format "%03d" index)))

(defn mixed-fields []
  (format "é %2s:%s:%03d%%%n" "x" nil 7 :unused))

(defn decimal-or-nil [present?]
  (format "%d" (if present? 7 nil)))

(defn big-integer []
  (format "%d" (biginteger 7)))

(defn wrong-decimal []
  (format "é %% %n %2s:%03d" nil "7"))

(defn wrong-bigint []
  (format "%d" 7N))

(defn missing-decimal []
  (format "%s %% %n %03d" "name"))

(defn wrong-template []
  (format 7))

(defn missing-template []
  (format))

(defn maybe-wrong-decimal [fixed?]
  (format "%d" (if fixed? 7 "7")))

(defn maybe-template [has-template?]
  (format (if has-template? "%d" nil) 7))

(defn dynamic-template [template]
  (format template))

(defn computed-constant []
  (format (str "%" "03d") 7))

(defn positional-template []
  (format "%2$s %d" 7 "two"))

(defn precision-template []
  (format "%.1f" 7.0))

(defn local-format []
  (let [format (fn [_ value] value)]
    (format "%d" "local")))

(defn qualified-format []
  (let [format (fn [_ value] value)]
    (clojure.core/format "%d" "not local")))

(defn hex-formats []
  [(format "%02X" 239) (format "%032x" 10) (format "%02X" nil)])

(defn byte->hex [byte]
  {:pre [(<= 0 byte 255)]}
  (format "%02X" byte))

(defn wrong-upper-hex []
  (format "%02X" "not a byte"))

(defn wrong-lower-hex []
  (format "%032x" 7N))

(defn alternate-hex []
  (format "%#x" 239))
