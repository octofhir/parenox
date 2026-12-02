(ns format-floating)

;; The timing label from clojure-lsp.shared.
(defn elapsed-ms [start-time end-time]
  (format "%.0fms" (float (/ (- end-time start-time) 1000000))))

(defn valid-boxes []
  [(format "%8.1f" 7.0)
   (format "%08.1f" 7M)
   (format "%f" nil)
   (format "%s %% %.1f %d" "value" (double 7) 8)])

(defn wrong-ratio [] (format "%.1f" 1/2))
(defn wrong-integer [] (format "%.1f" 7))
(defn wrong-bigint [] (format "%.1f" 7N))
(defn wrong-oversized-integer [] (format "%.1f" 9223372036854775808))
(defn wrong-string [] (format "%.1f" "7"))
(defn missing-value [] (format "%.1f"))

(defn shadowed-cast []
  (let [float (fn [_] 7)]
    (format "%.1f" (float 7))))

(defn mixed-num [ratio?]
  (format "%.1f" (if ratio? 1/2 7.0)))

(defn dynamic-template [template]
  (format template 7.0))

(defn unchecked-flags-and-indices []
  [(format "%+8.1f" 7.0)
   (format "%2$.1f" 0 7.0)
   (format "%.1s" "text")])

(defn invalid-precision-and-width []
  [(format "%.f" 7.0)
   (format "%.2147483648f" 7.0)
   (format "%0.1f" 7.0)])
